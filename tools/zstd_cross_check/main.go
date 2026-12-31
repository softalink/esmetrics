// Command zstdcheck exchanges zstd frames between the Rust port and both libraries used by VictoriaMetrics,
// see run.sh. It writes the frames of klauspost/compress to the given directory and decodes the Rust ones there.
package main

import (
	"bytes"
	"log"
	"math/rand"
	"os"
	"path/filepath"

	pure "github.com/klauspost/compress/zstd"
	cgo "github.com/valyala/gozstd"
)

func randomBytes(n int, limit int32) []byte {
	r := rand.New(rand.NewSource(1))
	b := make([]byte, n)
	for i := range b {
		b[i] = byte(r.Int31n(limit))
	}
	return b
}

// inputs must be the same as cross_inputs in crates/esm-encoding/src/zstd/tests.rs.
func inputs() map[string][]byte {
	return map[string][]byte{
		"a":         []byte("a"),
		"foobarbaz": []byte("foobarbaz"),
		"repeated":  bytes.Repeat([]byte("foobarbaz"), 200),
		"skewed":    randomBytes(8192, 8),
		"random":    randomBytes(64*1024, 256),
	}
}

func must(err error) {
	if err != nil {
		log.Fatal(err)
	}
}

func main() {
	dir := os.Args[1]
	enc, err := pure.NewWriter(nil, pure.WithEncoderCRC(false), pure.WithEncoderLevel(pure.EncoderLevelFromZstd(5)))
	must(err)
	dec, err := pure.NewReader(nil)
	must(err)
	checked := 0
	for name, want := range inputs() {
		must(os.WriteFile(filepath.Join(dir, "pure-"+name+".zst"), enc.EncodeAll(want, nil), 0o644))
		paths, err := filepath.Glob(filepath.Join(dir, "rust-*-"+name+".zst"))
		must(err)
		for _, path := range paths {
			frame, err := os.ReadFile(path)
			must(err)
			gotPure, err := dec.DecodeAll(frame, nil)
			must(err)
			gotCgo, err := cgo.Decompress(nil, frame)
			must(err)
			if !bytes.Equal(gotPure, want) || !bytes.Equal(gotCgo, want) {
				log.Fatalf("%s: unexpected data", path)
			}
			checked++
		}
	}
	if checked != 2*len(inputs()) {
		log.Fatalf("unexpected number of Rust frames: %d", checked)
	}
	log.Printf("both Go decoders read all the %d Rust frames", checked)
}
