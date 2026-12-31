// The Go half of the on-disk compatibility check. See run.sh.
package main

import (
	"bytes"
	"flag"
	"fmt"
	"log"
	"os"
	"slices"
	"sync/atomic"
	"time"

	"github.com/VictoriaMetrics/VictoriaMetrics/lib/mergeset"
)

const parts = 10

// partItems returns the items of the part n. They must be the same as in examples/interop.rs.
func partItems(n int) [][]byte {
	var items [][]byte
	for i := range 30_000 {
		items = append(items, fmt.Appendf(nil, "tag=some_common_value/%08d", i*parts+n))
	}
	x := uint64(n) + 1
	random := func(size int) []byte {
		b := make([]byte, size)
		for i := range b {
			x = x*6364136223846793005 + 1442695040888963407
			b[i] = byte(x >> 56)
		}
		return b
	}
	for i := range 5_000 {
		items = append(items, random(i%60))
	}
	for i := range 20 {
		items = append(items, random(20_000+i*2_000))
	}
	return append(items, bytes.Repeat([]byte("z"), 64*1024), nil, []byte("dup"), []byte("dup"))
}

func open(path string, readOnly bool) *mergeset.Table {
	var isReadOnly atomic.Bool
	isReadOnly.Store(readOnly)
	return mergeset.MustOpenTable(path, time.Second, nil, 0, nil, &isReadOnly)
}

func metrics(tb *mergeset.Table) *mergeset.TableMetrics {
	var m mergeset.TableMetrics
	tb.UpdateMetrics(&m)
	return &m
}

func check(path string) {
	var items [][]byte
	for n := range parts {
		items = append(items, partItems(n)...)
	}
	slices.SortFunc(items, bytes.Compare)
	tb := open(path, true)
	defer tb.MustClose()
	filePartsCount := metrics(tb).FilePartsCount
	var ts mergeset.TableSearch
	ts.Init(tb, false)
	defer ts.MustClose()
	ts.Seek(nil)
	for i, item := range items {
		if !ts.NextItem() {
			log.Fatalf("missing item %d: %v", i, ts.Error())
		}
		if !bytes.Equal(ts.Item, item) {
			log.Fatalf("unexpected item %d", i)
		}
	}
	if ts.NextItem() || ts.Error() != nil {
		log.Fatalf("superfluous item or error: %v", ts.Error())
	}
	for i := 0; i < len(items); i += 97 {
		if err := ts.FirstItemWithPrefix(items[i]); err != nil || !bytes.Equal(ts.Item, items[i]) {
			log.Fatalf("cannot find item %d: %v", i, err)
		}
	}
	fmt.Printf("go: checked %d items in %d parts\n", len(items), filePartsCount)
}

func main() {
	// lib/memory requires this.
	flag.Parse()
	path := os.Args[2]
	switch os.Args[1] {
	case "write":
		// Merges are disabled by the read-only mode, so every iteration creates a part.
		for n := range parts {
			tb := open(path, true)
			tb.AddItems(partItems(n))
			tb.MustClose()
		}
	case "merge":
		tb := open(path, false)
		for start := time.Now(); metrics(tb).FilePartsCount > 1; time.Sleep(10 * time.Millisecond) {
			if time.Since(start) > 30*time.Second {
				log.Fatalf("parts aren't merged: %+v", metrics(tb))
			}
		}
		fmt.Printf("go: %d file merges\n", metrics(tb).FileMergesCount)
		tb.MustClose()
	case "check":
		check(path)
	default:
		log.Fatalf("unknown command %q", os.Args[1])
	}
}
