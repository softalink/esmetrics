// Checks that Go v1.159.0 and the Rust port write the same index entries for the same series
// and read indexes written by each other. See run.sh
package storage

import (
	"bufio"
	"bytes"
	"context"
	"fmt"
	"maps"
	"math"
	"path/filepath"
	"slices"
	"sync/atomic"
	"testing"
	"time"

	"github.com/VictoriaMetrics/VictoriaMetrics/lib/encoding"
	"github.com/VictoriaMetrics/VictoriaMetrics/lib/mergeset"
	"github.com/VictoriaMetrics/VictoriaMetrics/lib/workingsetcache"
)

const compatSeries = 5000

// compatMetricName returns the name of the series i. It must match metric_name() from the Rust example.
func compatMetricName(i int) *MetricName {
	var mn MetricName
	switch i % 5 {
	case 0:
		mn.MetricGroup = fmt.Appendf(nil, "servers.host%d.cpu.%d", i%50, i%7)
	case 1:
		mn.MetricGroup = fmt.Appendf(nil, "special\x00\x01\x02.%d", i%3)
	default:
		mn.MetricGroup = fmt.Appendf(nil, "metric_%d", i%20)
	}
	if i%11 == 0 {
		// A metric without tags.
		mn.MetricGroup = fmt.Appendf(mn.MetricGroup, "_%d", i)
		return &mn
	}
	mn.AddTag("instance", fmt.Sprintf("host-%d", i))
	mn.AddTag("job", fmt.Sprintf("job-%d", i%3))
	if i%4 == 0 {
		mn.AddTag("tag\x01\xff", fmt.Sprintf("\xfe\x00value\x02%d", i%9))
	}
	if i%1000 == 1 {
		mn.AddTag("long", string(bytes.Repeat([]byte{'x', byte(i % 3)}, 5000)))
	}
	mn.sortTags()
	return &mn
}

func openCompatIndex(path string, disablePerDayIndex bool) *indexDB {
	s := &Storage{
		metricIDCache:      workingsetcache.New(1 << 20),
		metricNameCache:    workingsetcache.New(1 << 20),
		disablePerDayIndex: disablePerDayIndex,
	}
	var isReadOnly atomic.Bool
	var tr TimeRange
	tr.fromPartitionTimestamp(compatStart)
	return mustOpenIndexDB(uint64(tr.MinTimestamp), tr, "2026_01", path, s, &isReadOnly, false)
}

func compatFilters() [][]*TagFilters {
	newFilters := func(args ...any) *TagFilters {
		tfs := NewTagFilters()
		for i := 0; i < len(args); i += 4 {
			if err := tfs.Add([]byte(args[i].(string)), []byte(args[i+1].(string)), args[i+2].(bool), args[i+3].(bool)); err != nil {
				panic(err)
			}
		}
		return tfs
	}
	return [][]*TagFilters{
		nil,
		{newFilters()},
		{newFilters("", "metric_12", false, false)},
		{newFilters("", "metric_12", false, false, "job", "job-1", false, false)},
		{newFilters("", "metric_1.*", false, true, "job", "job-1|job-2", false, true, "instance", "host-1.*", true, true)},
		{newFilters("", `servers\.[^.]*\.cpu\.3`, false, true)},
		{newFilters("", "special\x00\x01\x02.1", false, false, "tag\x01\xff", "\xfe\x00value\x024", false, false)},
		{newFilters("tag\x01\xff", ".+", true, true), newFilters("job", "", false, false)},
		{newFilters("missing", "foo|", false, true, "job", "job-0", true, false)},
	}
}

func dumpIndex(db *indexDB, dumpPath string) {
	createDump(dumpPath, func(w *bufio.Writer) {
		// Rows with multiple metricIDs depend on the merges, so split them.
		lines := make(map[string]bool)
		is := db.getIndexSearch()
		is.ts.Seek(nil)
		for is.ts.NextItem() {
			item := is.ts.Item
			if item[0] != nsPrefixTagToMetricIDs && item[0] != nsPrefixDateTagToMetricIDs {
				lines[fmt.Sprintf("%x", item)] = true
				continue
			}
			var mp tagToMetricIDsRowParser
			if err := mp.Init(item, item[0]); err != nil {
				panic(err)
			}
			mp.ParseMetricIDs()
			prefix := mp.MarshalPrefix(nil)
			for _, metricID := range mp.MetricIDs {
				lines[fmt.Sprintf("%x", encoding.MarshalUint64(prefix[:len(prefix):len(prefix)], metricID))] = true
			}
		}
		if err := is.ts.Error(); err != nil {
			panic(err)
		}
		db.putIndexSearch(is)
		for _, line := range slices.Sorted(maps.Keys(lines)) {
			fmt.Fprintln(w, line)
		}

		ctx := context.Background()
		check := func(err error) {
			if err != nil {
				panic(err)
			}
		}
		dumpSet := func(name string, m map[string]struct{}) {
			for _, s := range slices.Sorted(maps.Keys(m)) {
				fmt.Fprintf(w, "%s %x\n", name, s)
			}
		}
		n, err := db.GetSeriesCount(ctx)
		check(err)
		fmt.Fprintf(w, "series %d\n", n)
		for _, tr := range []TimeRange{
			{compatStart, compatStart},
			{compatStart, compatStart + 2*msecPerDay},
			{0, math.MaxInt64},
		} {
			for i, tfss := range compatFilters() {
				fmt.Fprintf(w, "filters %d on [%d, %d]\n", i, tr.MinTimestamp, tr.MaxTimestamp)
				tsids, err := db.SearchTSIDs(ctx, nil, tfss, tr, 1e6)
				check(err)
				for _, t := range tsids {
					fmt.Fprintf(w, "tsid %d %d %d %d\n", t.MetricGroupID, t.JobID, t.InstanceID, t.MetricID)
				}
				names, err := db.SearchMetricNames(ctx, nil, tfss, tr, 1e6)
				check(err)
				slices.Sort(names)
				for _, name := range names {
					fmt.Fprintf(w, "name %x\n", name)
				}
				lns, err := db.SearchLabelNames(ctx, nil, tfss, tr, 1e6, 1e6)
				check(err)
				dumpSet("label", lns)
				for _, label := range []string{"__name__", "job", "tag\x01\xff"} {
					lvs, err := db.SearchLabelValues(ctx, nil, label, tfss, tr, 1e6, 1e6)
					check(err)
					dumpSet("value", lvs)
				}
				status, err := db.GetTSDBStatus(ctx, nil, tfss, uint64(compatStart)/msecPerDay, "job", 7, 1e6)
				check(err)
				fmt.Fprintf(w, "status %d %d\n", status.TotalSeries, status.TotalLabelValuePairs)
				for _, entries := range [][]TopHeapEntry{
					status.SeriesCountByMetricName,
					status.SeriesCountByLabelName,
					status.SeriesCountByFocusLabelValue,
					status.SeriesCountByLabelValuePair,
					status.LabelValueCountByLabelName,
				} {
					for _, e := range entries {
						fmt.Fprintf(w, "top %x %d\n", e.Name, e.Count)
					}
				}
			}
			paths, err := db.SearchGraphitePaths(ctx, nil, tr, nil, []byte("servers.host{1,2}*.*.[1-3]"), 1e6)
			check(err)
			dumpSet("path", paths)
		}
	})
}

var compatIndexModes = map[string]bool{"index-per-day": false, "index-global": true}

func TestGoCompatIndexWrite(t *testing.T) {
	dir := filepath.Join(compatDir(t), "go")
	for name, disablePerDayIndex := range compatIndexModes {
		db := openCompatIndex(filepath.Join(dir, name), disablePerDayIndex)
		for i := range compatSeries {
			mn := compatMetricName(i)
			var tsid TSID
			generateTSID(&tsid, mn)
			tsid.MetricID = 1767571200000000000 + uint64(i)
			date := uint64(compatStart)/msecPerDay + uint64(i%2)
			createAllIndexesForMetricName(db, mn, &tsid, date)
			if i%10 == 0 {
				db.createPerDayIndexes(date+1, &tsid, mn)
			}
			if i%1000 == 0 {
				db.tb.DebugFlush()
			}
		}
		db.tb.DebugFlush()
		tfs := NewTagFilters()
		if err := tfs.Add([]byte("instance"), []byte("host-.*7"), false, true); err != nil {
			t.Fatal(err)
		}
		if _, err := db.DeleteSeries(context.Background(), nil, []*TagFilters{tfs}, 1e6); err != nil {
			t.Fatal(err)
		}
		db.MustClose()
	}
}

func TestGoCompatIndexRead(t *testing.T) {
	dir := compatDir(t)
	for _, side := range []string{"go", "rust"} {
		for name, disablePerDayIndex := range compatIndexModes {
			db := openCompatIndex(filepath.Join(dir, side, name), disablePerDayIndex)
			dumpIndex(db, filepath.Join(dir, fmt.Sprintf("%s-%s.by-go", side, name)))
			db.MustClose()
		}
	}
}

const benchIndexSeries = 100_000

// benchCompatMetricName returns a name like the ones of TSBS cpu-only. It must match bench_metric_name() from the Rust example.
func benchCompatMetricName(i int) *MetricName {
	var mn MetricName
	mn.MetricGroup = fmt.Appendf(nil, "cpu_usage_%d", i%10)
	mn.AddTag("hostname", fmt.Sprintf("host_%d", i/10))
	mn.AddTag("region", fmt.Sprintf("region-%d", i/10%9))
	mn.AddTag("datacenter", fmt.Sprintf("datacenter-%d", i/10%27))
	mn.AddTag("rack", fmt.Sprintf("%d", i/10%100))
	mn.AddTag("os", "Ubuntu16.04LTS")
	mn.AddTag("team", fmt.Sprintf("team-%d", i/10%5))
	mn.sortTags()
	return &mn
}

func TestGoCompatIndexBench(t *testing.T) {
	db := openCompatIndex(filepath.Join(compatDir(t), "go-index-bench"), false)
	date := uint64(compatStart) / msecPerDay
	var names [][]byte
	var tsids []TSID
	for i := range benchIndexSeries {
		mn := benchCompatMetricName(i)
		var tsid TSID
		generateTSID(&tsid, mn)
		names = append(names, mn.Marshal(nil))
		tsids = append(tsids, tsid)
	}
	mns := make([]MetricName, benchIndexSeries)
	for i := range mns {
		if err := mns[i].Unmarshal(names[i]); err != nil {
			t.Fatal(err)
		}
	}
	print := func(name string, nanosPerOp float64) {
		fmt.Printf("%-40s %10.1f cpu-ns/op\n", name, nanosPerOp)
	}
	startCPU := cpuNanos()
	for i := range mns {
		db.createPerDayIndexes(date, &tsids[i], &mns[i])
		db.createPerDayIndexes(date+1, &tsids[i], &mns[i])
	}
	db.tb.DebugFlush()
	print("register series on 2 days", float64(cpuNanos()-startCPU)/(2*benchIndexSeries))

	// Prints the best result for a single thread. The CPU time of background merges isn't included.
	measure := func(name string, ops int, f func(i int)) {
		best := time.Duration(math.MaxInt64)
		for i := range 5 {
			start := time.Now()
			f(i)
			best = min(best, time.Since(start))
		}
		print(name, float64(best.Nanoseconds())/float64(ops))
	}
	// Wait for background merges, since the speed of searches depends on the number of parts.
	time.Sleep(3 * time.Second)
	var m mergeset.TableMetrics
	db.tb.UpdateMetrics(&m)
	fmt.Printf("%d in-memory parts, %d file parts\n", m.InmemoryPartsCount, m.FilePartsCount)
	is := db.getIndexSearch()
	measure("TSID by metric name", benchIndexSeries, func(_ int) {
		var tsid TSID
		for _, name := range names {
			if !is.getTSIDByMetricName(&tsid, name, date) {
				panic("missing TSID")
			}
		}
	})
	db.putIndexSearch(is)
	for _, x := range [][2]string{{"cpu_usage_1", "host_.*"}, {"cpu_usage_[1-3]", "host_1.*"}, {"cpu_usage_.*", "host_1|host_2"}} {
		measure(fmt.Sprintf("search TSIDs %s %s", x[0], x[1]), 1, func(i int) {
			tfs := NewTagFilters()
			_ = tfs.Add(nil, []byte(x[0]), false, true)
			_ = tfs.Add([]byte("hostname"), []byte(x[1]), false, true)
			_ = tfs.Add([]byte("x"), fmt.Appendf(nil, "%d", i), true, false)
			tr := TimeRange{compatStart, compatStart}
			if _, err := db.SearchTSIDs(context.Background(), nil, []*TagFilters{tfs}, tr, 1e6); err != nil {
				panic(err)
			}
		})
	}
	measure("label names", 1, func(_ int) {
		if _, err := db.SearchLabelNames(context.Background(), nil, nil, TimeRange{compatStart, compatStart}, 1e6, 1e6); err != nil {
			panic(err)
		}
	})
	measure("TSDB status", 1, func(_ int) {
		if _, err := db.GetTSDBStatus(context.Background(), nil, nil, date, "", 10, 1e6); err != nil {
			panic(err)
		}
	})
	db.MustClose()
}
