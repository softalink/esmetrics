#!/usr/bin/env python3
"""Writes go_tests.jsonl: every row of the table tests of app/vmselect/graphite{,ql}.

The Go test files are instrumented so that each table closure records its args and returns,
and are run through `go test -overlay`, so the Go expressions of the tables are evaluated by
Go itself. The sources aren't modified.

Usage: dump_tests.py <empty temp dir>
"""
import json, os, re, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
REF = subprocess.run([f"{HERE}/../../../tools/upstream.py", "home"], check=True, stdout=subprocess.PIPE, text=True).stdout.strip() + "/VictoriaMetrics"
FILES = {
    "app/vmselect/graphite": ["eval_test.go", "transform_test.go", "metrics_api_test.go", "natural_compare_test.go"],
    "app/vmselect/graphiteql": ["lexer_test.go", "parser_test.go"],
}
RECORDER = '''
import (
	"encoding/json"
	"os"
	"strconv"
)

type dumpSeries struct {
	Name, PathExpression string
	Tags       map[string]string
	Timestamps []int64
	Values     []string
}

func dumpRow(test, fn string, args ...any) {
	for i, a := range args {
		if ss, ok := a.([]*series); ok {
			ds := []dumpSeries{}
			for _, s := range ss {
				vs := []string{}
				for _, v := range s.Values {
					vs = append(vs, strconv.FormatFloat(v, 'g', -1, 64))
				}
				ds = append(ds, dumpSeries{s.Name, s.pathExpression, s.Tags, s.Timestamps, vs})
			}
			args[i] = ds
		}
		if b, ok := a.(byte); ok {
			args[i] = string(rune(b))
		}
	}
	f, err := os.OpenFile(os.Getenv("DUMP_OUT"), os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o600)
	if err != nil {
		panic(err)
	}
	defer f.Close()
	if err := json.NewEncoder(f).Encode(map[string]any{"test": test, "fn": fn, "args": args}); err != nil {
		panic(err)
	}
}
'''

def instrument(src):
    test, out = None, []
    for line in src.split("\n"):
        out.append(line)
        m = re.match(r"func (Test\w+)\(", line)
        if m:
            test = m.group(1)
        m = re.match(r"\t(\w+) := func\((.*)\) \{$", line)
        if m and test:
            names = [p.split()[0] for p in m.group(2).split(",")]
            out.append(f'\t\tdumpRow("{test}", "{m.group(1)}", {", ".join(names)})')
            out.append("\t\tif len(os.Args) > 0 {\n\t\t\treturn\n\t\t}")
    src = "\n".join(out)
    if '"os"' not in src:
        src = src.replace("import (\n", 'import (\n\t"os"\n', 1)
    return src

def main():
    tmp = os.path.abspath(sys.argv[1])
    dump = os.path.join(tmp, "go_tests.jsonl")
    if os.path.exists(dump):
        os.remove(dump)
    replace, tests = {}, {}
    for pkg, files in FILES.items():
        for name in files:
            with open(f"{REF}/{pkg}/{name}") as fh:
                src = fh.read()
            path = os.path.join(tmp, f"{os.path.basename(pkg)}_{name}")
            with open(path, "w") as fh:
                fh.write(instrument(src))
            replace[f"{REF}/{pkg}/{name}"] = path
            tests.setdefault(pkg, []).extend(re.findall(r"^func (Test\w+)\(", src, re.M))
        path = os.path.join(tmp, f"{os.path.basename(pkg)}_dump_recorder_test.go")
        with open(path, "w") as fh:
            body = RECORDER if pkg.endswith("graphite") else re.sub(
                r"\t\tif ss, ok := a\.\(\[\]\*series.*?args\[i\] = ds\n\t\t\}\n", "", RECORDER, flags=re.S).replace(
                '\t"strconv"\n', "")
            if not pkg.endswith("graphite"):
                body = re.sub(r"type dumpSeries struct \{.*?\n\}\n", "", body, flags=re.S)
            fh.write(f"package {os.path.basename(pkg)}\n" + body)
        replace[f"{REF}/{pkg}/zz_dump_recorder_test.go"] = path
    overlay = os.path.join(tmp, "overlay.json")
    with open(overlay, "w") as fh:
        json.dump({"Replace": replace}, fh)
    for pkg, names in tests.items():
        subprocess.run(["go", "test", "-mod=vendor", "-vet=off", "-count=1", "-overlay", overlay,
                        "-run", "^(" + "|".join(names) + ")$", "./" + pkg],
                       cwd=REF, check=True, env=dict(os.environ, DUMP_OUT=dump, GOFLAGS="", GOPROXY="off"))
    with open(dump) as src, open(os.path.join(HERE, "go_tests.jsonl"), "w") as dst:
        dst.write(src.read())

main()
