// Checks that Go v1.159.0 and the Rust port open whole storages written by each other, including the legacy layout,
// and measures ingestion in Go. It is added to package lib/storage by run.sh via a build overlay.
package storage

import (
	"bufio"
	"context"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"runtime/debug"
	"slices"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"
)

const (
	storageCompatSeries  = 200
	storageCompatDeleted = "h3"
)

// storageCompatMonths are the partitions; the last one receives the deleted series again.
var storageCompatMonths = []time.Month{3, 4, 5, 6}

// storageCompatRows returns rows for the given month. It must match rows() from the Rust example.
func storageCompatRows(month time.Month, prefix string) []MetricRow {
	r := compatRand(uint64(month))
	var mrs []MetricRow
	for _, day := range []int{1, 2, 3, 15, 28} {
		start := time.Date(2025, month, day, 0, 0, 0, 0, time.UTC).UnixMilli()
		for n := range int64(5) {
			for i := range storageCompatSeries {
				var mn MetricName
				mn.MetricGroup = fmt.Appendf(nil, "%s.m%d", prefix, i%20)
				mn.AddTag("host", fmt.Sprintf("h%d", i/20))
				mn.AddTag("special", "a\x00\x01\x02\xff"+fmt.Sprint(i%3))
				value := float64(r.next(1000)) / 8
				if i%20 == 1 {
					value = float64(n) * 1e6
				}
				mrs = append(mrs, MetricRow{MetricNameRaw: mn.marshalRaw(nil), Timestamp: start + n*60000 + int64(r.next(1000)), Value: value})
			}
		}
	}
	return mrs
}

func isDeletedRow(mr *MetricRow) bool {
	var mn MetricName
	if err := mn.UnmarshalRaw(mr.MetricNameRaw); err != nil {
		panic(err)
	}
	return string(mn.GetTagValue("host")) == storageCompatDeleted
}

func storageCompatFilters(key, value string, isRegexp bool) []*TagFilters {
	tfs := NewTagFilters()
	if err := tfs.Add([]byte(key), []byte(value), false, isRegexp); err != nil {
		panic(err)
	}
	return []*TagFilters{tfs}
}

func deleteCompatSeries(s *Storage) {
	s.DebugFlush()
	if _, err := s.DeleteSeries(context.Background(), nil, storageCompatFilters("host", storageCompatDeleted, false), 1e6); err != nil {
		panic(err)
	}
}

func fillCompatStorage(s *Storage) {
	last := storageCompatMonths[len(storageCompatMonths)-1]
	for _, month := range storageCompatMonths {
		if month == last {
			deleteCompatSeries(s)
		}
		s.AddRows(storageCompatRows(month, "pt"), 64)
	}
	s.DebugFlush()
}

func TestGoCompatStorageWrite(t *testing.T) {
	dir := filepath.Join(compatDir(t), "go")
	for _, name := range []string{"storage-per-day", "storage-global"} {
		s := MustOpenStorage(filepath.Join(dir, name), OpenOptions{DisablePerDayIndex: name == "storage-global"})
		fillCompatStorage(s)
		s.MustClose()
	}

	// The previous and the current legacy indexes with series deleted before and after the conversion.
	s := MustOpenStorage(filepath.Join(dir, "storage-legacy"), OpenOptions{})
	s.AddRows(storageCompatRows(1, "prev"), 64)
	deleteCompatSeries(s)
	s = mustConvertToLegacy(s)
	s.AddRows(storageCompatRows(2, "curr"), 64)
	s.DebugFlush()
	s = mustConvertToLegacy(s)
	deleteCompatSeries(s)
	fillCompatStorage(s)
	s.MustClose()
}

func dumpStorage(s *Storage, w *bufio.Writer) {
	ctx := context.Background()
	year := TimeRange{time.Date(2025, 1, 1, 0, 0, 0, 0, time.UTC).UnixMilli(), time.Date(2026, 1, 1, 0, 0, 0, 0, time.UTC).UnixMilli() - 1}
	day := TimeRange{time.Date(2025, 4, 2, 0, 0, 0, 0, time.UTC).UnixMilli(), time.Date(2025, 4, 3, 0, 0, 0, 0, time.UTC).UnixMilli() - 1}
	all := storageCompatFilters("", ".*", true)
	var lines []string
	add := func(format string, args ...any) { lines = append(lines, fmt.Sprintf(format, args...)) }
	check := func(err error) {
		if err != nil {
			panic(err)
		}
	}

	var sr Search
	sr.Init(ctx, nil, s, all, year, 1e6)
	for sr.NextMetricBlock(ctx) {
		var b Block
		sr.MetricBlockRef.BlockRef.MustReadBlock(&b)
		check(b.UnmarshalData())
		timestamps, values := b.AppendRowsWithTimeRangeFilter(nil, nil, year)
		for i, ts := range timestamps {
			add("sample %x %d %x", sr.MetricBlockRef.MetricName, ts, math.Float64bits(values[i]))
		}
	}
	check(sr.Error())
	sr.MustClose()

	for i, tr := range []TimeRange{year, day} {
		names, err := s.SearchMetricNames(ctx, nil, all, tr, 1e6)
		check(err)
		for _, name := range names {
			add("name%d %x", i, name)
		}
		names, err = s.SearchLabelNames(ctx, nil, nil, tr, 1e6, 1e6)
		check(err)
		for _, name := range names {
			add("label_name%d %x", i, name)
		}
		for _, label := range []string{"__name__", "host", "special"} {
			names, err = s.SearchLabelValues(ctx, nil, label, nil, tr, 1e6, 1e6)
			check(err)
			for _, name := range names {
				add("label_value%d %s %x", i, label, name)
			}
		}
		names, err = s.SearchGraphitePaths(ctx, nil, tr, []byte("*.m1*"), 1e6)
		check(err)
		for _, name := range names {
			add("graphite_path%d %x", i, name)
		}
	}
	var m Metrics
	s.UpdateMetrics(&m)
	add("deleted %d", m.DeletedMetricsCount)

	// The same rows are added again by every reader.
	slices.Sort(lines)
	for _, line := range slices.Compact(lines) {
		fmt.Fprintln(w, line)
	}
}

func TestGoCompatStorageRead(t *testing.T) {
	dir := compatDir(t)
	for _, name := range []string{"go/storage-per-day", "go/storage-global", "go/storage-legacy", "rust/storage-per-day", "rust/storage-global"} {
		s := MustOpenStorage(filepath.Join(dir, name), OpenOptions{DisablePerDayIndex: strings.HasSuffix(name, "-global")})
		createDump(filepath.Join(dir, strings.ReplaceAll(name, "/", "-")+".by-go"+os.Getenv("GOCOMPAT_PASS")), func(w *bufio.Writer) { dumpStorage(s, w) })

		// All the series must be found in the index.
		last := storageCompatMonths[len(storageCompatMonths)-1]
		for _, month := range storageCompatMonths {
			var mrs []MetricRow
			for _, mr := range storageCompatRows(month, "pt") {
				if month == last || !isDeletedRow(&mr) {
					mrs = append(mrs, mr)
				}
			}
			s.AddRows(mrs, 64)
		}
		if n := s.newTimeseriesCreated.Load(); n != 0 {
			t.Fatalf("%s: %d series are created again", name, n)
		}
		s.MustClose()
	}
}

const (
	ingestHosts   = 4000
	ingestWorkers = 4
)

var ingestTags = []string{"hostname", "region", "datacenter", "rack", "os", "arch", "team", "service", "service_version", "service_environment"}

// ingestTagValue returns values similar to the ones from TSBS. It must match tag_value() from the Rust example.
func ingestTagValue(host, tag int) string {
	switch tag {
	case 0:
		return fmt.Sprintf("host_%d", host)
	case 1:
		return fmt.Sprintf("eu-central-%d", host%9)
	case 2:
		return fmt.Sprintf("eu-central-%d%c", host%9, 'a'+host%3)
	case 3:
		return fmt.Sprint(host * 7 % 100)
	case 4:
		return "Ubuntu16.04LTS"
	case 5:
		return "x64"
	case 6:
		return []string{"SF", "NYC", "LON", "CHI"}[host%4]
	case 7:
		return fmt.Sprint(host * 3 % 20)
	case 8:
		return fmt.Sprint(host % 2)
	default:
		return []string{"production", "staging", "test"}[host%3]
	}
}

var ingestFields = []string{"user", "system", "idle", "nice", "iowait", "irq", "softirq", "steal", "guest", "guest_nice"}

func rusageNanos() int64 {
	var ru syscall.Rusage
	if err := syscall.Getrusage(syscall.RUSAGE_SELF, &ru); err != nil {
		panic(err)
	}
	return ru.Utime.Nano() + ru.Stime.Nano()
}

func peakRSS() string {
	data, _ := os.ReadFile("/proc/self/status")
	for _, line := range strings.Split(string(data), "\n") {
		if strings.HasPrefix(line, "VmHWM") {
			return strings.Join(strings.Fields(line)[1:], " ")
		}
	}
	return "?"
}

// TestGoCompatIngestBench ingests GOCOMPAT_STEPS samples for each of 40K series.
func TestGoCompatIngestBench(t *testing.T) {
	dir := filepath.Join(compatDir(t), "go-ingest")
	// The same as in the main() of victoria-metrics.
	debug.SetGCPercent(30)
	var steps int
	_, _ = fmt.Sscan(os.Getenv("GOCOMPAT_STEPS"), &steps)
	generateOnly := os.Getenv("GOCOMPAT_GENERATE_ONLY") != ""

	// Raw names are created in advance, since this is the work of vminsert.
	names := make([][]byte, 0, ingestHosts*len(ingestFields))
	for host := range ingestHosts {
		var labels []byte
		for tag, key := range ingestTags {
			labels = marshalBytesFast(labels, []byte(key))
			labels = marshalBytesFast(labels, []byte(ingestTagValue(host, tag)))
		}
		for _, field := range ingestFields {
			name := marshalBytesFast(slices.Clone(labels), nil)
			names = append(names, marshalBytesFast(name, []byte("cpu_usage_"+field)))
		}
	}
	var s *Storage
	if !generateOnly {
		s = MustOpenStorage(dir, OpenOptions{Retention: 10 * 365 * 24 * time.Hour})
	}
	start, startCPU := time.Now(), rusageNanos()
	var wg sync.WaitGroup
	for worker := range ingestWorkers {
		wg.Go(func() {
			names := names[worker*len(names)/ingestWorkers : (worker+1)*len(names)/ingestWorkers]
			r := compatRand(uint64(worker))
			values := make([]int64, len(names))
			mrs := make([]MetricRow, len(names))
			for step := range steps {
				for i := range values {
					values[i] = min(max(values[i]+int64(r.next(3))-1, 0), 100)
					mrs[i] = MetricRow{MetricNameRaw: names[i], Timestamp: compatStart + int64(step)*10000, Value: float64(values[i])}
				}
				if s != nil {
					s.AddRows(mrs, 64)
				}
			}
		})
	}
	wg.Wait()
	samples := float64(steps * len(names))
	ingested, ingestedCPU := time.Since(start), rusageNanos()-startCPU
	if s != nil {
		var m Metrics
		s.UpdateMetrics(&m)
		s.MustClose()
		if m.RowsAddedTotal != uint64(samples) || m.NewTimeseriesCreated != uint64(len(names)) {
			t.Fatalf("unexpected counters: rows=%d, series=%d", m.RowsAddedTotal, m.NewTimeseriesCreated)
		}
	}
	fmt.Printf("go   %.0fM samples: ingest %.1f cpu-ns/sample, %.1f wall-ns/sample; with close %.1f cpu-ns/sample; peak RSS %s\n",
		samples/1e6, float64(ingestedCPU)/samples, float64(ingested.Nanoseconds())/samples, float64(rusageNanos()-startCPU)/samples, peakRSS())
}
