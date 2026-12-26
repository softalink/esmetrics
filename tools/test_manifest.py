#!/usr/bin/env python3
"""Track parity between Go tests in scope and their Rust ports.

  test_manifest.py gen     rewrite docs/tests/go_tests.tsv from the Go sources
  test_manifest.py check   compare it with `cargo test -- --list` and docs/tests/exclusions.tsv

A Go `TestFooBar_Success` in package lib/x maps to a Rust test whose path contains the
module path of the package (last component) and whose name is the snake_case form.
Exclusions need a written reason: <pkg>\t<GoTest>\t<reason>.
"""
import collections, os, re, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REF = os.path.expanduser(os.environ.get("VM_REF", "~/esmetrics-ref/VictoriaMetrics"))
MANIFEST, EXCL = f"{ROOT}/docs/tests/go_tests.tsv", f"{ROOT}/docs/tests/exclusions.tsv"
PREFIX = "github.com/VictoriaMetrics/VictoriaMetrics/"


def go(*args):
    return subprocess.run(["go", *args], cwd=REF, check=True, capture_output=True, text=True).stdout


def snake(name):
    s = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", name)
    s = re.sub(r"([A-Z]+)([A-Z][a-z])", r"\1_\2", s)
    return re.sub(r"_+", "_", s).lower()


def norm(name):
    return re.sub(r"[^a-z0-9]", "", name.lower())


def tests_in(path):
    out = []
    for f in sorted(os.listdir(path)):
        if f.endswith("_test.go"):
            with open(os.path.join(path, f)) as fh:
                out += [(f, m) for m in re.findall(r"^func (Test\w+)\(", fh.read(), re.M) if m != "TestMain"]
    return out


def gen():
    pkgs = [p[len(PREFIX):] for p in go("list", "-deps", "./app/victoria-metrics").split() if p.startswith(PREFIX)]
    rows = [(p, f, t) for p in pkgs for f, t in tests_in(os.path.join(REF, p))]
    mql = os.path.expanduser("~/esmetrics-ref/ext/metricsql")
    if not mql or not any(f.endswith("_test.go") for f in os.listdir(mql)):
        sys.exit(f"metricsql module with tests not found: {mql!r} (vendored copies have no tests)")
    for sub in ("", "binaryop"):
        rows += [(f"metricsql/{sub}".rstrip("/"), f, t) for f, t in tests_in(os.path.join(mql, sub))]
    os.makedirs(os.path.dirname(MANIFEST), exist_ok=True)
    with open(MANIFEST, "w") as fh:
        fh.writelines("\t".join(r) + "\n" for r in sorted(rows))
    print(f"{len(rows)} Go tests in {len({r[0] for r in rows})} packages")


def rust_tests():
    out = subprocess.run(["cargo", "test", "--workspace", "--release", "--", "--list", "--format=terse"], cwd=ROOT,
                         capture_output=True, text=True)
    if out.returncode:
        sys.exit(out.stderr[-4000:])
    ignored = subprocess.run(["cargo", "test", "--workspace", "--release", "--", "--list", "--ignored", "--format=terse"],
                             cwd=ROOT, capture_output=True, text=True).stdout
    pick = lambda s: [l.rsplit(": ", 1)[0] for l in s.splitlines() if l.endswith(": test")]
    return pick(out.stdout), pick(ignored)


def check():
    rows = [l.rstrip("\n").split("\t") for l in open(MANIFEST)]
    excl = {}
    if os.path.exists(EXCL):
        for l in open(EXCL):
            if l.strip() and not l.startswith("#"):
                pkg, test, reason = l.rstrip("\n").split("\t", 2)
                excl[(pkg, test)] = reason
    tests, ignored = rust_tests()
    have = collections.defaultdict(set)
    for t in tests:
        parts = t.split("::")
        have[norm(parts[-1].removeprefix("test_"))].update(norm(p) for p in parts[:-1])
    missing = collections.defaultdict(list)
    for pkg, _, test in rows:
        leaf = norm(os.path.basename(pkg))
        if (pkg, test) not in excl and leaf not in have.get(norm(test.removeprefix("Test")), ()):
            missing[pkg].append(test)
    n = sum(map(len, missing.values()))
    for pkg, ts in sorted(missing.items(), key=lambda kv: -len(kv[1])):
        print(f"{len(ts):4} missing  {pkg}" + ("" if "-v" not in sys.argv else "\n       " + "\n       ".join(ts)))
    print(f"ported {len(rows) - n - len(excl)}/{len(rows)}, excluded {len(excl)}, missing {n}, ignored {len(ignored)}")
    sys.exit(1 if n or ignored else 0)


{"gen": gen, "check": check}[sys.argv[1]]()
