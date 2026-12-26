// Command rwsend sends Prometheus remote write requests: rwsend <url> <targets> <iterations> [pace, ms].
//
// Every target has 100 series with 8 labels, and every iteration sends one sample per series with 4 workers.
// With a pace, iterations start at this interval, so all the servers ingest at the same rate.
package main

import (
	"bytes"
	"encoding/binary"
	"fmt"
	"math"
	"math/rand"
	"net/http"
	"os"
	"strconv"
	"sync"
	"time"

	"github.com/golang/snappy"
)

const (
	metricsPerTarget = 100
	seriesPerRequest = 2000
	startTimestamp   = int64(1766000000000)
	scrapeInterval   = 15000
)

// appendField appends a length-delimited protobuf field.
func appendField(b []byte, tag byte, data []byte) []byte {
	b = append(b, tag)
	b = binary.AppendUvarint(b, uint64(len(data)))
	return append(b, data...)
}

func marshalLabels(target, metric int) []byte {
	var dst []byte
	for _, l := range [][2]string{
		{"__name__", fmt.Sprintf("node_some_metric_name_%d_total", metric)},
		{"cluster", "prod-eu-west-1"},
		{"container", "node-exporter"},
		{"instance", fmt.Sprintf("10.0.%d.%d:9100", target/250, target%250)},
		{"job", "kubernetes-node-exporter"},
		{"mode", fmt.Sprintf("mode%d", metric%8)},
		{"namespace", "monitoring"},
		{"pod", fmt.Sprintf("node-exporter-%05x", target*7919)},
	} {
		label := appendField(nil, 0x0a, []byte(l[0]))
		label = appendField(label, 0x12, []byte(l[1]))
		dst = appendField(dst, 0x0a, label)
	}
	return dst
}

// nextValue mixes integer counters, gauges with 2 decimals, float counters and constants.
func nextValue(r *rand.Rand, series int, prev float64) float64 {
	switch series % 4 {
	case 0:
		return prev + float64(r.Intn(1000))
	case 1:
		return math.Round(r.NormFloat64()*1000) / 100
	case 2:
		return prev + math.Round(r.Float64()*1500)/100
	}
	return float64(series % 7)
}

func send(url string, body []byte) {
	req, err := http.NewRequest("POST", url, bytes.NewReader(body))
	if err != nil {
		panic(err)
	}
	req.Header.Set("Content-Encoding", "snappy")
	req.Header.Set("Content-Type", "application/x-protobuf")
	req.Header.Set("X-Prometheus-Remote-Write-Version", "0.1.0")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		panic(err)
	}
	resp.Body.Close()
	if resp.StatusCode/100 != 2 {
		panic(resp.Status)
	}
}

func intArg(n int) int {
	v, err := strconv.Atoi(os.Args[n])
	if err != nil {
		panic(err)
	}
	return v
}

func main() {
	url, targets, iterations := os.Args[1], intArg(2), intArg(3)
	pace := time.Duration(0)
	if len(os.Args) > 4 {
		pace = time.Duration(intArg(4)) * time.Millisecond
	}
	var series [][]byte
	for t := range targets {
		for m := range metricsPerTarget {
			series = append(series, marshalLabels(t, m))
		}
	}
	values := make([]float64, len(series))
	r := rand.New(rand.NewSource(1))
	next := time.Now()
	for i := range iterations {
		var requests [][]byte
		for start := 0; start < len(series); start += seriesPerRequest {
			var body []byte
			for s := start; s < min(start+seriesPerRequest, len(series)); s++ {
				values[s] = nextValue(r, s, values[s])
				jitter := s / metricsPerTarget * 37 % scrapeInterval
				sample := binary.LittleEndian.AppendUint64([]byte{0x09}, math.Float64bits(values[s]))
				sample = binary.AppendUvarint(append(sample, 0x10), uint64(startTimestamp+int64(i*scrapeInterval+jitter)))
				body = appendField(body, 0x0a, appendField(bytes.Clone(series[s]), 0x12, sample))
			}
			requests = append(requests, snappy.Encode(nil, body))
		}
		ch := make(chan []byte)
		var wg sync.WaitGroup
		for range 4 {
			wg.Add(1)
			go func() {
				defer wg.Done()
				for body := range ch {
					send(url, body)
				}
			}()
		}
		for _, body := range requests {
			ch <- body
		}
		close(ch)
		wg.Wait()
		if pace > 0 {
			next = next.Add(pace)
			time.Sleep(time.Until(next))
		}
	}
}
