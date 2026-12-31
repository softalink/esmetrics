// Writes the test fixtures of crates/esmctl with the Go code of Prometheus.
//
// Build it inside of the VictoriaMetrics tree, e.g. with `go build -overlay`, and pass the output directory.
package main

import (
	"bytes"
	"context"
	"encoding/binary"
	"fmt"
	"hash/fnv"
	"log/slog"
	"math"
	"math/rand"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/gogo/protobuf/proto"
	"github.com/golang/snappy"
	"github.com/prometheus/prometheus/model/histogram"
	"github.com/prometheus/prometheus/model/labels"
	"github.com/prometheus/prometheus/model/value"
	"github.com/prometheus/prometheus/prompb"
	"github.com/prometheus/prometheus/storage"
	"github.com/prometheus/prometheus/storage/remote"
	"github.com/prometheus/prometheus/tsdb"
	"github.com/prometheus/prometheus/tsdb/chunkenc"
	"github.com/prometheus/prometheus/tsdb/tombstones"
)

func must(err error) {
	if err != nil {
		panic(err)
	}
}

var out string

func write(name string, b []byte) {
	must(os.MkdirAll(filepath.Dir(filepath.Join(out, name)), 0o755))
	must(os.WriteFile(filepath.Join(out, name), b, 0o644))
}

func testHistogram(mul int64) *histogram.Histogram {
	return &histogram.Histogram{
		Schema:          0,
		Count:           uint64(10 * mul),
		Sum:             25.5 * float64(mul),
		ZeroThreshold:   0.001,
		ZeroCount:       uint64(2 * mul),
		PositiveSpans:   []histogram.Span{{Offset: 0, Length: 2}},
		PositiveBuckets: []int64{1 * mul, 2 * mul},
		NegativeSpans:   []histogram.Span{{Offset: 0, Length: 1}},
		NegativeBuckets: []int64{4 * mul},
	}
}

type nopFlusher struct{}

func (nopFlusher) Flush() {}

func histogramChunk(n int) []byte {
	c := chunkenc.NewHistogramChunk()
	app, err := c.Appender()
	must(err)
	for i := 1; i <= n; i++ {
		_, _, _, err := app.AppendHistogram(nil, 0, int64(i)*1000, testHistogram(int64(i)), true)
		must(err)
	}
	return c.Bytes()
}

// The inputs of the tests of app/vmctl/remoteread.
func remoteRead() {
	write("remoteread/histogram_chunk.bin", histogramChunk(2))
	fc := chunkenc.NewFloatHistogramChunk()
	app, err := fc.Appender()
	must(err)
	_, _, _, err = app.AppendFloatHistogram(nil, 0, 1000, testHistogram(1).ToFloat(nil), true)
	must(err)
	write("remoteread/float_histogram_chunk.bin", fc.Bytes())

	hLabels := []prompb.Label{{Name: "__name__", Value: "request_duration_seconds"}, {Name: "job", Value: "bar"}}
	readResp := &prompb.ReadResponse{Results: []*prompb.QueryResult{{Timeseries: []*prompb.TimeSeries{
		{Labels: []prompb.Label{{Name: "__name__", Value: "cpu_usage"}, {Name: "job", Value: "bar"}}, Samples: []prompb.Sample{{Timestamp: 1000, Value: 1.5}}},
		{Labels: hLabels, Histograms: []prompb.Histogram{prompb.FromIntHistogram(1000, testHistogram(1))}},
	}}}}
	data, err := proto.Marshal(readResp)
	must(err)
	write("remoteread/read_response.bin", snappy.Encode(nil, data))

	// More fields than the Go test uses.
	fh := prompb.FromFloatHistogram(-5, nhcb().ToFloat(nil))
	readResp = &prompb.ReadResponse{Results: []*prompb.QueryResult{{}, {Timeseries: []*prompb.TimeSeries{
		{Labels: hLabels, Samples: []prompb.Sample{{Timestamp: -1, Value: math.Inf(1)}, {Timestamp: 0, Value: 0}},
			Exemplars: []prompb.Exemplar{{Labels: hLabels, Value: 1, Timestamp: 2}}, Histograms: []prompb.Histogram{fh}},
	}}}}
	data, err = proto.Marshal(readResp)
	must(err)
	write("remoteread/read_response_nhcb.bin", snappy.Encode(nil, data))

	xc := chunkenc.NewXORChunk()
	xApp, err := xc.Appender()
	must(err)
	xApp.Append(0, 1000, 1.5)
	res := &prompb.ChunkedReadResponse{ChunkedSeries: []*prompb.ChunkedSeries{
		{Labels: hLabels, Chunks: []prompb.Chunk{{Type: prompb.Chunk_HISTOGRAM, Data: histogramChunk(1)}}},
		{Labels: []prompb.Label{{Name: "__name__", Value: "cpu_usage"}}, Chunks: []prompb.Chunk{{Type: prompb.Chunk_XOR, Data: xc.Bytes()}}},
		{Labels: []prompb.Label{{Name: "__name__", Value: "memory_usage"}}, Chunks: []prompb.Chunk{{Type: prompb.Chunk_UNKNOWN, Data: xc.Bytes()}}},
	}}
	data, err = proto.Marshal(res)
	must(err)
	var buf bytes.Buffer
	_, err = remote.NewChunkedWriter(&buf, nopFlusher{}).Write(data)
	must(err)
	write("remoteread/stream_response.bin", buf.Bytes())

	req := &prompb.ReadRequest{
		Queries: []*prompb.Query{{StartTimestampMs: 1000, EndTimestampMs: 1999, Matchers: []*prompb.LabelMatcher{
			{Type: prompb.LabelMatcher_RE, Name: "__name__", Value: ".*"}, {Type: prompb.LabelMatcher_RE, Name: "job", Value: ""}}}},
		AcceptedResponseTypes: []prompb.ReadRequest_ResponseType{prompb.ReadRequest_STREAMED_XOR_CHUNKS},
	}
	data, err = proto.Marshal(req)
	must(err)
	write("remoteread/read_request_stream.bin", data)
	req = &prompb.ReadRequest{Queries: []*prompb.Query{{StartTimestampMs: 0, EndTimestampMs: -1}}}
	data, err = proto.Marshal(req)
	must(err)
	write("remoteread/read_request_samples.bin", data)
}

func nhcb() *histogram.Histogram {
	return &histogram.Histogram{Schema: histogram.CustomBucketsSchema, Count: 15, Sum: 18.4,
		PositiveSpans:   []histogram.Span{{Offset: 0, Length: 2}, {Offset: 1, Length: 1}},
		PositiveBuckets: []int64{3, 2, 2}, CustomValues: []float64{0.5, 1.25, 7.0001e9}}
}

func randSpans(r *rand.Rand, first int32) ([]histogram.Span, int) {
	var s []histogram.Span
	n := 0
	for i := range r.Intn(4) {
		sp := histogram.Span{Offset: int32(r.Intn(5)), Length: uint32(r.Intn(5))}
		if i == 0 {
			sp.Offset = first
		}
		s = append(s, sp)
		n += int(sp.Length)
	}
	return s, n
}

func randInt(r *rand.Rand) int64 {
	return r.Int63() >> uint(r.Intn(63)) >> 8
}

func bits(v float64) string { return fmt.Sprintf("%x", math.Float64bits(v)) }

func floatHistogramText(fh *histogram.FloatHistogram) string {
	var sb strings.Builder
	fmt.Fprintf(&sb, "%s/%s/%s", bits(fh.Count), bits(fh.ZeroCount), bits(fh.Sum))
	it := fh.AllBucketIterator()
	for it.Next() {
		b := it.At()
		fmt.Fprintf(&sb, "/%s:%s:%s", bits(b.Lower), bits(b.Upper), bits(b.Count))
	}
	return sb.String()
}

func chunkLine(w *bytes.Buffer, c chunkenc.Chunk) {
	fmt.Fprintf(w, "%d %x", c.Encoding(), c.Bytes())
	it := c.Iterator(nil)
	for typ := it.Next(); typ != chunkenc.ValNone; typ = it.Next() {
		switch typ {
		case chunkenc.ValFloat:
			t, v := it.At()
			fmt.Fprintf(w, " %d=%s", t, bits(v))
		case chunkenc.ValHistogram:
			t, h := it.AtHistogram(nil)
			fmt.Fprintf(w, " %d=%s", t, floatHistogramText(h.ToFloat(nil)))
		case chunkenc.ValFloatHistogram:
			t, h := it.AtFloatHistogram(nil)
			fmt.Fprintf(w, " %d=%s", t, floatHistogramText(h))
		}
	}
	must(it.Err())
	fmt.Fprintln(w)
}

// Chunks with all the encodings and their samples.
func chunks() {
	r := rand.New(rand.NewSource(1))
	var w bytes.Buffer
	stale := math.Float64frombits(value.StaleNaN)
	for _, enc := range []chunkenc.Encoding{chunkenc.EncXOR, chunkenc.EncXOR2} {
		for k := range 24 {
			c, err := chunkenc.NewEmptyChunk(enc)
			must(err)
			app, err := c.Appender()
			must(err)
			t, v := randInt(r), r.NormFloat64()
			var st int64
			for i := range k * 4 {
				switch r.Intn(4) {
				case 0:
					v = r.NormFloat64()
				case 1:
					v += float64(r.Intn(10))
				}
				x := v
				if r.Intn(9) == 0 {
					x = stale
				}
				if k%3 == 1 && i >= k/2 {
					st = t - int64(r.Intn(3)*1000)
				}
				app.Append(st, t, x)
				t += 15000
				if r.Intn(3) == 0 {
					t += r.Int63() >> uint(24+r.Intn(38))
				}
			}
			chunkLine(&w, c)
		}
	}
	schemas := []int32{0, 3, 8, -4, -9, 5, 12, 1, histogram.CustomBucketsSchema}
	for _, enc := range []chunkenc.Encoding{chunkenc.EncHistogram, chunkenc.EncFloatHistogram, chunkenc.EncHistogramST, chunkenc.EncFloatHistogramST} {
		for k := range 27 {
			c, err := chunkenc.NewEmptyChunk(enc)
			must(err)
			app, err := c.Appender()
			must(err)
			h := &histogram.Histogram{Schema: schemas[k%len(schemas)], CounterResetHint: histogram.GaugeType}
			var np, nn int
			if h.Schema == histogram.CustomBucketsSchema {
				h.PositiveSpans, np = randSpans(r, 0)
				total := 0
				for _, s := range h.PositiveSpans {
					total += int(s.Offset) + int(s.Length)
				}
				b := -3.0
				for range total + k%2 {
					b += float64(r.Intn(5000)+1) / []float64{1000, 7}[r.Intn(2)]
					h.CustomValues = append(h.CustomValues, b)
				}
			} else {
				h.PositiveSpans, np = randSpans(r, int32(r.Intn(40)-20))
				h.NegativeSpans, nn = randSpans(r, int32(r.Intn(40)-20))
				h.ZeroThreshold = []float64{0, 0.001, 0.25, math.Ldexp(1, -128)}[r.Intn(4)]
				if k == 0 {
					// The bounds at the end of the range of numbers.
					h.PositiveSpans, np = []histogram.Span{{Offset: 1022, Length: 4}}, 4
					h.NegativeSpans, nn = []histogram.Span{{Offset: -1076, Length: 6}}, 6
				}
			}
			t := randInt(r)
			var st int64
			for i := range k%7 + 1 {
				h := h.Copy()
				if h.Schema != histogram.CustomBucketsSchema {
					h.ZeroCount = uint64(randInt(r))
				}
				h.Count = uint64(randInt(r))
				h.Sum = r.NormFloat64()
				for range np {
					h.PositiveBuckets = append(h.PositiveBuckets, randInt(r)>>8)
				}
				for range nn {
					h.NegativeBuckets = append(h.NegativeBuckets, randInt(r)>>8)
				}
				// Nothing can be appended after a staleness marker.
				if i > 0 && i == k%7 && r.Intn(2) == 0 {
					h.Sum = stale
				}
				if k%3 == 1 {
					st = t - int64(r.Intn(3)*1000)
				}
				if enc == chunkenc.EncHistogram || enc == chunkenc.EncHistogramST {
					_, _, app, err = app.AppendHistogram(nil, st, t, h, true)
				} else {
					fh := h.ToFloat(nil)
					for i := range fh.PositiveBuckets {
						fh.PositiveBuckets[i] /= 3
					}
					_, _, app, err = app.AppendFloatHistogram(nil, st, t, fh, true)
				}
				must(err)
				t += randInt(r)>>20 + 1
			}
			chunkLine(&w, c)
		}
	}
	write("tsdb/chunks.txt", w.Bytes())
}

func summary(b tsdb.BlockReader, mint, maxt int64, name, re string) string {
	var sb strings.Builder
	q, err := tsdb.NewBlockQuerier(b, mint, maxt)
	must(err)
	defer q.Close()
	ss := q.Select(context.Background(), false, nil, labels.MustNewMatcher(labels.MatchRegexp, name, re))
	n := 0
	for ss.Next() {
		n++
		s := ss.At()
		var ls []string
		s.Labels().Range(func(l labels.Label) { ls = append(ls, l.Name+"="+l.Value) })
		h := fnv.New64a()
		count := 0
		it := s.Iterator(nil)
		for typ := it.Next(); typ != chunkenc.ValNone; typ = it.Next() {
			if typ != chunkenc.ValFloat {
				continue
			}
			t, v := it.At()
			var buf [16]byte
			binary.BigEndian.PutUint64(buf[:], uint64(t))
			binary.BigEndian.PutUint64(buf[8:], math.Float64bits(v))
			h.Write(buf[:])
			count++
		}
		must(it.Err())
		fmt.Fprintf(&sb, "%s %d %x\n", strings.Join(ls, ","), count, h.Sum64())
	}
	must(ss.Err())
	return fmt.Sprintf("query\t%d\t%d\t%s\t%s\t%d\n", mint, maxt, name, re, n) + sb.String()
}

func block() {
	r := rand.New(rand.NewSource(2))
	const start = 1700000000000 / 7200000 * 7200000
	var series []storage.Series
	for i := range 70 {
		ls := labels.FromStrings("__name__", fmt.Sprintf("metric_%d", i%4), "instance", fmt.Sprintf("host-%03d", i), "job", []string{"a", "b"}[i%2])
		if i%5 == 0 {
			ls = labels.NewBuilder(ls).Set("extra", fmt.Sprintf("%dé", i/20)).Labels()
		}
		var smpls []tsdbSample
		t := int64(start) + int64(r.Intn(1000))
		v := 0.0
		for j := range r.Intn(200) + 1 {
			v += float64(r.Intn(100)) / 8
			s := tsdbSample{t: t, v: v}
			if i%10 == 3 && j > 100 {
				s.h = testHistogram(int64(j))
			}
			smpls = append(smpls, s)
			t += 15000 + int64(r.Intn(3))
		}
		series = append(series, &listSeries{ls, smpls})
	}
	dir, err := os.MkdirTemp("", "block")
	must(err)
	defer os.RemoveAll(dir)
	logger := slog.New(slog.DiscardHandler)
	path, err := tsdb.CreateBlock(series, dir, 0, logger)
	must(err)
	b, err := tsdb.OpenBlock(logger, path, nil, nil)
	must(err)
	del := func(mint, maxt int64, name, re string) {
		must(b.Delete(context.Background(), mint, maxt, labels.MustNewMatcher(labels.MatchRegexp, name, re)))
	}
	del(start+100000, start+300000, "instance", "host-01.*")
	del(start+500000, start+700000, "instance", "host-01[3-5]")
	del(0, math.MaxInt64, "instance", "host-02[01]")
	must(b.Close())
	b, err = tsdb.OpenBlock(logger, path, nil, nil)
	must(err)
	var sb strings.Builder
	m := b.Meta()
	for _, q := range [][2]string{
		{"", ".*"}, {"", ".+"}, {"", ""}, {"", "x"}, {"job", ".*"}, {"job", ".+"}, {"job", ""}, {"job", "a"}, {"extra", ""}, {"extra", ".+"},
		{"extra", "(0é)?"}, {"extra", "|1é"}, {"extra", "[^0].*"}, {"extra", ".é"}, {"instance", "host-0(0|3)[0-4]"}, {"nosuch", ".*"}, {"nosuch", ".+"},
		{"nosuch", "a|"}, {"instance", "HOST-001"}, {"instance", "(?i)HOST-001|host-069"},
	} {
		sb.WriteString(summary(b, m.MinTime, m.MaxTime, q[0], q[1]))
	}
	sb.WriteString(summary(b, start+200000, start+1800000, "", ".*"))
	sb.WriteString(summary(b, start+200000, start+200001, "", ".*"))
	sb.WriteString(summary(b, 0, 5, "", ".*"))
	must(b.Close())
	write("tsdb/block/expected.txt", []byte(sb.String()))
	id := filepath.Base(path)
	for _, f := range []string{"meta.json", "index", "tombstones", "chunks/000001"} {
		data, err := os.ReadFile(filepath.Join(path, f))
		must(err)
		write("tsdb/block/"+id+"/"+f, data)
	}
}

type tsdbSample struct {
	t int64
	v float64
	h *histogram.Histogram
}

type listSeries struct {
	ls labels.Labels
	s  []tsdbSample
}

func (l *listSeries) Labels() labels.Labels { return l.ls }
func (l *listSeries) Iterator(chunkenc.Iterator) chunkenc.Iterator {
	return &listIter{s: l.s, i: -1}
}

type listIter struct {
	chunkenc.Iterator
	s []tsdbSample
	i int
}

func (l *listIter) Next() chunkenc.ValueType {
	l.i++
	if l.i >= len(l.s) {
		return chunkenc.ValNone
	}
	if l.s[l.i].h != nil {
		return chunkenc.ValHistogram
	}
	return chunkenc.ValFloat
}
func (l *listIter) At() (int64, float64) { return l.s[l.i].t, l.s[l.i].v }
func (l *listIter) AtHistogram(*histogram.Histogram) (int64, *histogram.Histogram) {
	return l.s[l.i].t, l.s[l.i].h
}
func (l *listIter) AtT() int64 { return l.s[l.i].t }
func (l *listIter) Err() error { return nil }

// Prints what the expectations in the tests are based on.
func info() {
	const mi, ma = math.MinInt64, math.MaxInt64
	for _, c := range []struct {
		in tombstones.Intervals
		n  tombstones.Interval
	}{
		{nil, tombstones.Interval{1, 2}},
		{tombstones.Intervals{{1, 2}}, tombstones.Interval{1, 2}},
		{tombstones.Intervals{{1, 4}, {6, 6}}, tombstones.Interval{5, 6}},
		{tombstones.Intervals{{1, 10}, {12, 20}, {25, 30}}, tombstones.Interval{21, 25}},
		{tombstones.Intervals{{1, 10}, {12, 20}, {25, 30}}, tombstones.Interval{22, 23}},
		{tombstones.Intervals{{1, 2}, {3, 5}, {7, 7}}, tombstones.Interval{6, 7}},
		{tombstones.Intervals{{1, 10}, {12, 20}, {25, 30}}, tombstones.Interval{18, 23}},
		{tombstones.Intervals{{1, 10}, {12, 20}, {25, 30}}, tombstones.Interval{9, 23}},
		{tombstones.Intervals{{1, 10}, {12, 20}, {25, 30}}, tombstones.Interval{9, 230}},
		{tombstones.Intervals{{5, 10}, {12, 20}, {25, 30}}, tombstones.Interval{1, 4}},
		{tombstones.Intervals{{5, 10}, {12, 20}, {25, 30}}, tombstones.Interval{11, 14}},
		{tombstones.Intervals{{5, 10}, {12, 20}, {25, 30}}, tombstones.Interval{1, 3}},
		{tombstones.Intervals{{5, 10}, {12, 20}, {25, 30}}, tombstones.Interval{35, 40}},
		{tombstones.Intervals{{1, 10}}, tombstones.Interval{mi, 5}},
		{tombstones.Intervals{{1, 10}, {15, 20}}, tombstones.Interval{mi, 12}},
		{tombstones.Intervals{{1, 10}}, tombstones.Interval{5, ma}},
	} {
		in := fmt.Sprint(c.in)
		fmt.Println(in, c.n, c.in.Add(c.n))
	}
	for _, s := range []string{"2020", "", "2020-13-01T00:00:00Z", "2021-02-29T00:00:00Z", "2020-01-01T24:00:00Z", "2020-01-01T00:00:00", "2020-01-01T00:00:00Zz",
		"2024-02-29T1:02:03.5+13:45", "2022-01-31T23:59:59.999999999Z", "2020-01-01T00:00:00+25:00", "2020-01-01T00:00:00+0100", "2020-1-01T00:00:00Z", "2020-01-01 00:00:00Z", "2020-00-01T00:00:00Z", "2020-01-01T00:00:00.Z", "2020-01-01T00:60:00Z", "2020-01-01T00:00:00,123-01:30"} {
		t, err := time.Parse(time.RFC3339, s)
		fmt.Printf("%q: %s | %s | %d | %v\n", s, t, t.Format(time.RFC3339), t.UnixNano(), err)
	}
	fmt.Println(time.UnixMilli(-1).UTC())
	for _, v := range []any{1e8, 123456789.0, 1e20, 1e21, 0.00001, 100000.0, 1000000.0, 1.0, math.Copysign(0, -1), math.NaN(), 5e-324, 123456.7, float32(1.1)} {
		fmt.Printf("%v ", v)
	}
	fmt.Println()
}

func main() {
	out = os.Args[1]
	info()
	remoteRead()
	chunks()
	block()
}
