// Checks that Go v1.159.0 and the Rust port read parts and partitions written by each other,
// and measures the same work in Go. It is added to package lib/storage by run.sh via a build overlay.
package storage

import (
	"bufio"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"sync/atomic"
	"syscall"
	"testing"

	"github.com/VictoriaMetrics/VictoriaMetrics/lib/decimal"
	"github.com/VictoriaMetrics/VictoriaMetrics/lib/uint64set"
)

// compatStart is 2026-01-05T00:00:00Z
const compatStart = int64(1767571200000)

type compatRand uint64

func (r *compatRand) next(n uint64) uint64 {
	*r = *r*6364136223846793005 + 1442695040888963407
	return uint64(*r>>33) % n
}

// compatRows returns 4 overlapping sets of rows. It must match rows() from the Rust example.
func compatRows() [4][]rawRow {
	var rowss [4][]rawRow
	r := compatRand(1)
	add := func(metricID uint64, i, timestamp int64, value float64, precisionBits uint8) {
		n := uint64(i) / 700 % 4
		if i%10 == 0 {
			n = r.next(4)
		}
		rowss[n] = append(rowss[n], rawRow{
			TSID:          TSID{MetricGroupID: metricID % 7, JobID: uint32(metricID % 3), InstanceID: uint32(metricID % 5), MetricID: metricID},
			Timestamp:     timestamp,
			Value:         value,
			PrecisionBits: precisionBits,
		})
	}
	// Series with irregular timestamps shared by all of them.
	var jitter [3000]int64
	for i := range jitter {
		jitter[i] = int64(r.next(900))
	}
	for id := uint64(0); id < 40; id++ {
		v := int64(50)
		for i := int64(0); i < 3000; i++ {
			v += int64(r.next(11)) - 5
			add(id, i, compatStart+i*1000+jitter[i], float64(v), 64)
		}
	}
	// Series shifted in time relative to each other.
	for id := uint64(100); id < 110; id++ {
		for i := int64(0); i < 500; i++ {
			add(id, i, compatStart+int64(id)+i*15000, float64(r.next(1000))/10, 64)
		}
	}
	// Many small series, which need multiple index blocks.
	for id := uint64(1000); id < 4000; id++ {
		for i := int64(0); i <= int64(id%3); i++ {
			add(id, i, compatStart+i*10000+int64(r.next(5000)), float64(r.next(1e9))/1e3, 64)
		}
	}
	// A big counter, which needs multiple full blocks.
	c := uint64(0)
	for i := int64(0); i < 30000; i++ {
		c += r.next(100000)
		add(5000, i, compatStart+i*2000, float64(c), 64)
	}
	// Const, delta const, periodic and lossy data; special values.
	special := []float64{math.Inf(1), math.Inf(-1), decimal.StaleNaN, 0, 1e-30, -1e30}
	for i := int64(0); i < 9000; i++ {
		ts := compatStart + i*5000
		add(5001, i, ts, 42.5, 64)
		add(5002, i, ts, float64(i*3), 64)
		add(5003, i, ts, float64((i%50)*(i%50)*1234567), 64)
		add(5004, i, ts+int64(r.next(4000)), float64(r.next(1e6)), 5)
		add(5005, i, ts+int64(r.next(4000)), float64(r.next(1e6)), 30)
		if i < 60 {
			add(5006, i, ts, special[i%6], 64)
		}
	}
	return rowss
}

func compatDir(t testing.TB) string {
	dir := os.Getenv("GOCOMPAT_DIR")
	if !filepath.IsAbs(dir) {
		t.Skip("GOCOMPAT_DIR must be set to an absolute path; use run.sh")
	}
	return dir
}

func dumpBlock(w *bufio.Writer, b *Block) {
	bh := &b.bh
	if err := b.UnmarshalData(); err != nil {
		panic(fmt.Errorf("cannot unmarshal block: %w", err))
	}
	fmt.Fprintf(w, "%d %d %d %d min=%d max=%d scale=%d bits=%d rows=%d\n", bh.TSID.MetricGroupID, bh.TSID.JobID, bh.TSID.InstanceID, bh.TSID.MetricID,
		bh.MinTimestamp, bh.MaxTimestamp, bh.Scale, bh.PrecisionBits, len(b.values))
	for i, v := range b.values {
		fmt.Fprintf(w, "%d %d\n", b.timestamps[i], v)
	}
}

func createDump(path string, f func(w *bufio.Writer)) {
	file, err := os.Create(path)
	if err != nil {
		panic(err)
	}
	w := bufio.NewWriter(file)
	f(w)
	if err := w.Flush(); err != nil {
		panic(err)
	}
	if err := file.Close(); err != nil {
		panic(err)
	}
}

// dumpPart reads the part sequentially, like merges do.
func dumpPart(partPath, dumpPath string) {
	createDump(dumpPath, func(w *bufio.Writer) {
		var bsr blockStreamReader
		bsr.MustInitFromFilePart(partPath)
		defer bsr.MustClose()
		blocks, rows := uint64(0), uint64(0)
		for bsr.NextBlock() {
			blocks++
			rows += uint64(bsr.Block.bh.RowsCount)
			dumpBlock(w, &bsr.Block)
		}
		if err := bsr.Error(); err != nil {
			panic(err)
		}
		if blocks != bsr.ph.BlocksCount || rows != bsr.ph.RowsCount {
			panic(fmt.Errorf("unexpected number of blocks and rows: %d, %d; want %s", blocks, rows, &bsr.ph))
		}
	})
}

func compatMerge(srcPaths []string, dstPath string) {
	var bsrs []*blockStreamReader
	for _, path := range srcPaths {
		bsr := getBlockStreamReader()
		bsr.MustInitFromFilePart(path)
		bsrs = append(bsrs, bsr)
	}
	var ph partHeader
	bsw := getBlockStreamWriter()
	bsw.MustInitFromFilePart(dstPath, false, 3)
	var rowsMerged, rowsDeleted atomic.Uint64
	if err := mergeBlockStreams(&ph, bsw, bsrs, nil, &uint64set.Set{}, 0, &rowsMerged, &rowsDeleted); err != nil {
		panic(err)
	}
	ph.MustWriteMetadata(dstPath)
	for _, bsr := range bsrs {
		putBlockStreamReader(bsr)
	}
}

// dumpPartition searches for all the series in the partition.
func dumpPartition(pt *partition, dumpPath string) {
	createDump(dumpPath, func(w *bufio.Writer) {
		seen := make(map[TSID]bool)
		var tsidss [][]TSID
		for _, rows := range compatRows() {
			var tsids []TSID
			for _, r := range rows {
				if !seen[r.TSID] {
					seen[r.TSID] = true
					tsids = append(tsids, r.TSID)
				}
			}
			for _, tsid := range tsids {
				tsidss = append(tsidss, []TSID{tsid})
			}
		}
		var pts partitionSearch
		pts.Init(pt, mergeSortedTSIDs(tsidss), pt.tr)
		var b Block
		for pts.NextBlock() {
			pts.BlockRef.MustReadBlock(&b)
			dumpBlock(w, &b)
		}
		if err := pts.Error(); err != nil {
			panic(err)
		}
		pts.MustClose()
	})
}

func compatStorage() *Storage {
	return &Storage{retentionMsecs: 100 * 365 * 24 * 3600 * 1000}
}

func partitionPaths(dir string) (string, string, string) {
	return filepath.Join(dir, "small"), filepath.Join(dir, "big"), filepath.Join(dir, "indexdb")
}

func TestGoCompatWrite(t *testing.T) {
	dir := filepath.Join(compatDir(t), "go")
	var paths []string
	rowss := compatRows()
	for i, rows := range rowss {
		var mp inmemoryPart
		mp.InitFromRows(append([]rawRow{}, rows...))
		path := filepath.Join(dir, fmt.Sprintf("part%d", i))
		mp.MustStoreToDisk(path)
		paths = append(paths, path)
	}
	compatMerge(paths, filepath.Join(dir, "merged"))

	small, big, idb := partitionPaths(filepath.Join(dir, "partition"))
	pt := mustCreatePartition(compatStart, small, big, idb, compatStorage())
	for _, rows := range rowss {
		pt.AddRows(rows)
		pt.flushInmemoryRowsToFiles()
	}
	pt.MustClose()
}

// TestGoCompatRead dumps everything written by both sides.
func TestGoCompatRead(t *testing.T) {
	dir := compatDir(t)
	for _, side := range []string{"go", "rust"} {
		var paths []string
		for i := range 4 {
			paths = append(paths, filepath.Join(dir, side, fmt.Sprintf("part%d", i)))
			dumpPart(paths[i], filepath.Join(dir, fmt.Sprintf("%s-part%d.by-go", side, i)))
		}
		dumpPart(filepath.Join(dir, side, "merged"), filepath.Join(dir, side+"-merged.by-go"))
		// Merge the parts written by this side.
		merged := filepath.Join(dir, side, "merged-by-go")
		compatMerge(paths, merged)
		dumpPart(merged, filepath.Join(dir, side+"-remerged.by-go"))

		small, big, idb := partitionPaths(filepath.Join(dir, side, "partition"))
		pt := mustOpenPartition(filepath.Join(small, "2026_01"), filepath.Join(big, "2026_01"), filepath.Join(idb, "2026_01"), compatStorage())
		dumpPartition(pt, filepath.Join(dir, side+"-partition.by-go"))
		pt.MustClose()
	}
}

const (
	benchRows   = 100_000
	benchSeries = 40_000
	benchParts  = 15
)

// benchCompatRows returns rows for 4000 hosts with 10 metrics each, scraped every 10 seconds.
// It must match bench_rows() from the Rust example.
func benchCompatRows() [][]rawRow {
	r := compatRand(1)
	var values [benchSeries]int64
	for i := range values {
		values[i] = int64(r.next(100))
	}
	rowss := make([][]rawRow, benchParts)
	for n := range benchRows * benchParts {
		id := uint64(n % benchSeries)
		v := min(max(values[id]+int64(r.next(3))-1, 0), 100)
		values[id] = v
		rowss[n/benchRows] = append(rowss[n/benchRows], rawRow{
			TSID: TSID{
				MetricGroupID: (id%10 + 1) * 0x9E3779B97F4A7C15,
				InstanceID:    uint32((id/10 + 1) * 0x9E3779B1),
				MetricID:      1767571200000000000 + id,
			},
			Timestamp:     compatStart + int64(n/benchSeries)*10000,
			Value:         float64(v),
			PrecisionBits: 64,
		})
	}
	return rowss
}

// cpuNanos returns the CPU time of the process including GC. Other processes affect it less than the wall time.
func cpuNanos() int64 {
	var ru syscall.Rusage
	if err := syscall.Getrusage(syscall.RUSAGE_SELF, &ru); err != nil {
		panic(err)
	}
	return ru.Utime.Nano() + ru.Stime.Nano()
}

func BenchmarkGoCompatInitFromRows(b *testing.B) {
	rowss := benchCompatRows()
	b.ReportAllocs()
	buf := make([]rawRow, benchRows)
	var size uint64
	startCPU := cpuNanos()
	for i := 0; b.Loop(); i++ {
		// InitFromRows sorts the rows in place.
		copy(buf, rowss[i%benchParts])
		mp := getInmemoryPart()
		mp.InitFromRows(buf)
		size = mp.size()
		putInmemoryPart(mp)
	}
	b.ReportMetric(float64(cpuNanos()-startCPU)/float64(b.N*benchRows), "cpu-ns/sample")
	b.ReportMetric(float64(size), "part-bytes")
}

func BenchmarkGoCompatMerge(b *testing.B) {
	var mps []*inmemoryPart
	for _, rows := range benchCompatRows() {
		mps = append(mps, newTestInmemoryPart(rows))
	}
	benchmarkGoCompatMerge(b, mps, 2.5)
}

// BenchmarkGoCompatMergeMedium merges 15 parts with 100 rows per block.
func BenchmarkGoCompatMergeMedium(b *testing.B) {
	r := compatRand(1)
	values := make([]int64, 4000)
	var mps []*inmemoryPart
	for part := range benchParts {
		var rows []rawRow
		for id := range values {
			for i := range 100 {
				v := min(max(values[id]+int64(r.next(3))-1, 0), 100)
				values[id] = v
				rows = append(rows, rawRow{
					TSID:          TSID{MetricID: uint64(id)},
					Timestamp:     compatStart + int64(part*100+i)*10000,
					Value:         float64(v),
					PrecisionBits: 64,
				})
			}
		}
		mps = append(mps, newTestInmemoryPart(rows))
	}
	benchmarkGoCompatMerge(b, mps, 100)
}

func benchmarkGoCompatMerge(b *testing.B, mps []*inmemoryPart, rowsPerBlock float64) {
	rowsCount := 0
	for _, mp := range mps {
		rowsCount += int(mp.ph.RowsCount)
	}
	b.ReportAllocs()
	var rowsMerged, rowsDeleted atomic.Uint64
	var size uint64
	startCPU := cpuNanos()
	for b.Loop() {
		var bsrs []*blockStreamReader
		for _, mp := range mps {
			bsr := getBlockStreamReader()
			bsr.MustInitFromInmemoryPart(mp)
			bsrs = append(bsrs, bsr)
		}
		mpOut := getInmemoryPart()
		bsw := getBlockStreamWriter()
		bsw.MustInitFromInmemoryPart(mpOut, getCompressLevel(rowsPerBlock))
		if err := mergeBlockStreams(&mpOut.ph, bsw, bsrs, nil, &uint64set.Set{}, 0, &rowsMerged, &rowsDeleted); err != nil {
			panic(err)
		}
		size = mpOut.size()
		putInmemoryPart(mpOut)
		putBlockStreamWriter(bsw)
		for _, bsr := range bsrs {
			putBlockStreamReader(bsr)
		}
	}
	b.ReportMetric(float64(cpuNanos()-startCPU)/float64(b.N*rowsCount), "cpu-ns/sample")
	b.ReportMetric(float64(size), "part-bytes")
}
