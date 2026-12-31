// Command tenantformat writes encodings of the cluster version for the tests of crates/esm-storage-cluster,
// or checks an index and a data dir written by them. See run.sh.
package main

import (
	"bytes"
	"flag"
	"fmt"
	"os"

	"github.com/VictoriaMetrics/VictoriaMetrics/lib/storage"
)

func main() {
	flag.Parse()
	if err := run(flag.Arg(0), flag.Arg(1)); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func run(golden, dir string) error {
	if dir == "" {
		var b bytes.Buffer
		storage.WriteTenantFormat(&b)
		return os.WriteFile(golden, b.Bytes(), 0o644)
	}
	data, err := os.ReadFile(golden)
	if err != nil {
		return err
	}
	if err := storage.CheckTenantIndex(dir+"/index", string(data)); err != nil {
		return fmt.Errorf("index: %w", err)
	}
	if err := storage.CheckTenantStorage(dir + "/storage"); err != nil {
		return fmt.Errorf("storage: %w", err)
	}
	fmt.Println("OK: Go reads", dir)
	return nil
}
