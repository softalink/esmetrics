package storage

import (
	"context"
	"encoding/hex"
	"fmt"
	"io"
	"os"
	"reflect"
	"slices"
	"sort"
	"strings"
	"sync/atomic"
	"time"

	"github.com/VictoriaMetrics/VictoriaMetrics/lib/encoding"
	"github.com/VictoriaMetrics/VictoriaMetrics/lib/mergeset"
	"github.com/VictoriaMetrics/VictoriaMetrics/lib/prompb"
)

// The first date of the series. Every series has its own date, so rows of different series aren't merged.
const tenantFormatDate = 20000

type tenantFormatSeries struct {
	raw  []byte
	mn   MetricName
	tsid TSID
}

// The ids contain the bytes 0, 1 and 2, which are special characters in the index.
// crates/esm-storage-cluster/tests/go_format.rs has the same list.
func tenantFormatInput() []tenantFormatSeries {
	tenants := [][2]uint32{{0, 0}, {1, 2}, {0x01020001, 0xfffe0102}, {2, 0}, {0, 7}}
	names := [][]prompb.Label{
		{{Name: "__name__", Value: "cpu_usage"}, {Name: "job", Value: "node"}, {Name: "instance", Value: "a:9100"}},
		{{Name: "__name__", Value: "foo.bar.baz"}, {Name: "x", Value: "a\x00b\x01c\x02d"}, {Name: "empty", Value: ""}},
		{{Name: "dc", Value: "west"}},
	}
	var result []tenantFormatSeries
	for _, tenant := range tenants {
		for _, labels := range names {
			var s tenantFormatSeries
			s.raw = MarshalMetricNameRaw(nil, tenant[0], tenant[1], labels)
			if err := s.mn.UnmarshalRaw(s.raw); err != nil {
				panic(err)
			}
			s.mn.sortTags()
			generateTSID(&s.tsid, &s.mn)
			s.tsid.MetricID = 1000 + uint64(len(result))
			result = append(result, s)
		}
	}
	return result
}

func openTenantFormatIndex(path string, disablePerDayIndex bool) *indexDB {
	s := &Storage{disablePerDayIndex: disablePerDayIndex}
	tr := TimeRange{MinTimestamp: 0, MaxTimestamp: 1 << 60}
	return mustOpenIndexDB(1, tr, "tenants", path, s, &atomic.Bool{}, false)
}

func tenantFormatItems(db *indexDB) []string {
	var ts mergeset.TableSearch
	ts.Init(db.tb, false)
	defer ts.MustClose()
	var items []string
	ts.Seek(nil)
	for ts.NextItem() {
		items = append(items, hex.EncodeToString(ts.Item))
	}
	if err := ts.Error(); err != nil {
		panic(err)
	}
	return items
}

// WriteTenantFormat writes the encodings of the cluster version to w.
func WriteTenantFormat(w io.Writer) {
	put := func(kind string, b []byte) { fmt.Fprintf(w, "%s %s\n", kind, hex.EncodeToString(b)) }
	series := tenantFormatInput()
	for i := range series {
		s := &series[i]
		put("raw_name", s.raw)
		put("name", s.mn.Marshal(nil))
		put("display", []byte(s.mn.String()))
		put("tsid", s.tsid.Marshal(nil))
		bh := blockHeader{
			TSID: s.tsid, MinTimestamp: 1000, MaxTimestamp: 2000 + int64(i), FirstValue: -5, TimestampsBlockOffset: 7, ValuesBlockOffset: 8,
			TimestampsBlockSize: 9, ValuesBlockSize: 10, RowsCount: 11, Scale: -3,
			TimestampsMarshalType: encoding.MarshalTypeDeltaConst, ValuesMarshalType: encoding.MarshalTypeConst, PrecisionBits: 64,
		}
		put("block_header", bh.Marshal(nil))
		mr := metaindexRow{TSID: s.tsid, MinTimestamp: 1000, MaxTimestamp: 2000 + int64(i), IndexBlockOffset: 5, BlockHeadersCount: 6, IndexBlockSize: 7}
		put("metaindex_row", mr.Marshal(nil))
	}

	rows := make([]rawRow, len(series))
	for i := range rows {
		rows[i] = rawRow{TSID: series[len(rows)-1-i].tsid, Timestamp: 1, Value: 1, PrecisionBits: 64}
	}
	rrs := rawRowsSort(rows)
	sort.Sort(&rrs)
	for i := range rows {
		put("sorted_tsid", rows[i].TSID.Marshal(nil))
	}

	for _, disablePerDayIndex := range []bool{false, true} {
		path, err := os.MkdirTemp("", "tenant-format")
		if err != nil {
			panic(err)
		}
		defer os.RemoveAll(path)
		db := openTenantFormatIndex(path+"/index", disablePerDayIndex)
		kind := "per_day_item"
		if disablePerDayIndex {
			kind = "global_item"
		}
		for i := range series {
			db.createGlobalIndexes(&series[i].tsid, &series[i].mn)
			db.createPerDayIndexes(tenantFormatDate+uint64(i), &series[i].tsid, &series[i].mn)
		}
		db.tb.DebugFlush()
		for _, item := range tenantFormatItems(db) {
			fmt.Fprintf(w, "%s %s\n", kind, item)
		}
		db.MustClose()
	}

	// Rows with common tags of the same and of different tenants.
	var rowsToMerge []string
	for _, tenant := range [][2]uint32{{0, 0}, {0, 1}, {0x01010101, 0x01000201}} {
		for _, date := range []uint64{globalIndexDate, tenantFormatDate} {
			is := indexSearch{accountID: tenant[0], projectID: tenant[1]}
			for id := uint64(1); id <= 5; id++ {
				b := is.marshalCommonPrefixForDate(nil, date)
				b = marshalTagValue(b, []byte("job"))
				b = marshalTagValue(b, []byte("node"))
				rowsToMerge = append(rowsToMerge, string(encoding.MarshalUint64(b, id)))
			}
		}
	}
	slices.Sort(rowsToMerge)
	var data []byte
	var items []mergeset.Item
	for _, row := range rowsToMerge {
		put("row_to_merge", []byte(row))
		start := len(data)
		data = append(data, row...)
		items = append(items, mergeset.Item{Start: uint32(start), End: uint32(len(data))})
	}
	data, items = mergeTagToMetricIDsRows(data, items)
	for _, it := range items {
		put("merged_row", it.Bytes(data))
	}
}

// CheckTenantIndex opens a per-day index written by another implementation, compares its items with the per_day_item lines
// of golden and finds every series in it.
func CheckTenantIndex(path, golden string) error {
	db := openTenantFormatIndex(path, false)
	defer db.MustClose()
	var want []string
	for _, line := range strings.Split(golden, "\n") {
		if item, ok := strings.CutPrefix(line, "per_day_item "); ok {
			want = append(want, item)
		}
	}
	if got := tenantFormatItems(db); !slices.Equal(got, want) {
		return fmt.Errorf("unexpected items; got %d; want %d", len(got), len(want))
	}
	for i, s := range tenantFormatInput() {
		date := tenantFormatDate + uint64(i)
		is := db.getIndexSearch(s.mn.AccountID, s.mn.ProjectID)
		var tsid TSID
		name := s.mn.Marshal(nil)
		if !is.getTSIDByMetricName(&tsid, name, date) || tsid != s.tsid {
			return fmt.Errorf("cannot find TSID for %s: got %+v; want %+v", s.mn.String(), tsid, s.tsid)
		}
		if got, ok := is.searchMetricName(nil, date, tsid.MetricID); !ok || string(got) != string(name) {
			return fmt.Errorf("cannot find the name for %+v; got %q", tsid, got)
		}
		db.putIndexSearch(is)
		// The series must be found by filters of its tenant only.
		for _, accountID := range []uint32{s.mn.AccountID, s.mn.AccountID + 1} {
			tfs := NewTagFilters(accountID, s.mn.ProjectID)
			if err := tfs.Add(s.mn.Tags[0].Key, s.mn.Tags[0].Value, false, false); err != nil {
				return err
			}
			is := db.getIndexSearch(accountID, s.mn.ProjectID)
			ids, _, err := is.getMetricIDsForDateTagFilter(context.Background(), nil, &tfs.tfs[0], date, tfs.commonPrefix, 10, 1<<40)
			db.putIndexSearch(is)
			if err != nil {
				return err
			}
			if got, want := ids.Len(), map[bool]int{true: 1, false: 0}[accountID == s.mn.AccountID]; got != want {
				return fmt.Errorf("unexpected number of series for %s with accountID=%d; got %d; want %d", s.mn.String(), accountID, got, want)
			}
		}
	}
	return nil
}

// CheckTenantStorage opens a data dir written by another implementation and reads the samples of every tenant from it.
//
// It must contain the series from tenantFormatInput with a single sample, whose value is the number of the series.
func CheckTenantStorage(path string) error {
	s := MustOpenStorage(path, OpenOptions{Retention: 100 * 365 * 24 * time.Hour})
	defer s.MustClose()
	tr := TimeRange{MinTimestamp: 0, MaxTimestamp: time.Now().UnixMilli() + 1000}
	values := make(map[string][]float64)
	want := make(map[string][]float64)
	seen := make(map[TenantToken]bool)
	for i, series := range tenantFormatInput() {
		mn := &series.mn
		want[mn.String()] = []float64{float64(i)}
		tenant := TenantToken{AccountID: mn.AccountID, ProjectID: mn.ProjectID}
		if seen[tenant] {
			continue
		}
		seen[tenant] = true
		// The filter matches all the series, since none of them has this label.
		tfs := NewTagFilters(mn.AccountID, mn.ProjectID)
		if err := tfs.Add([]byte("missing"), []byte("x"), true, false); err != nil {
			return err
		}
		var search Search
		search.Init(context.Background(), nil, s, []*TagFilters{tfs}, tr, 1000)
		for search.NextMetricBlock(context.Background()) {
			var b Block
			search.MetricBlockRef.BlockRef.MustReadBlock(&b)
			if err := b.UnmarshalData(); err != nil {
				return err
			}
			var name MetricName
			if err := name.Unmarshal(search.MetricBlockRef.MetricName); err != nil {
				return err
			}
			_, floats := b.AppendRowsWithTimeRangeFilter(nil, nil, tr)
			values[name.String()] = append(values[name.String()], floats...)
		}
		err := search.Error()
		search.MustClose()
		if err != nil {
			return err
		}
	}
	if !reflect.DeepEqual(values, want) {
		return fmt.Errorf("unexpected samples; got %v; want %v", values, want)
	}
	return nil
}
