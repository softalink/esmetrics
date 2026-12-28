#!/usr/bin/env python3
"""Track parity between Go tests in scope and their Rust ports.

  test_manifest.py gen                rewrite docs/tests/go_tests.tsv from the Go sources
  test_manifest.py check [-v]         compare it with `cargo test -- --list` and docs/tests/exclusions.tsv
  test_manifest.py check --complete   the same, but fail if any test is still "todo"
  test_manifest.py check --debug      the same, but list the tests of a debug build

Columns of go_tests.tsv: tree, package, file, Go test, state, hash of the source of the test function.

- tree: `single` (VictoriaMetrics) or `cluster` (VictoriaMetrics-cluster).
- state: `required` or `todo`. `gen` derives it from FINISHED below, so don't edit it: add an app or a library there when
  its port is done. A cluster test is also required if its function and the code of its package (without tests) are the same
  as in the single tree, and the test there is required.
- hash: covers the tokens of the test function after its name, but neither whitespace and comments nor the helpers it calls.

How tests match: a Go `TestFooBar_Success` in package lib/x maps to a Rust test whose path contains the module path of
the package (last component) and whose name is the snake_case form.
- Go tests with the same hash may share a Rust test. This concerns both trees and the files for different build tags.
  Different ones need a Rust test each.
- The packages in PRODUCTS belong to one tree, and their tests count only for it. Several of them compile the same files, so a test
  in such a file runs once for each tree. The tests of all the other packages count for both trees.
- If a cluster test differs from the single one, its Rust test must be in a package of the cluster, or in a module `cluster_tree`.
  Tests in such modules never count for the single tree.
- The name of an integration test counts as a module.

`check` exits with 1 if a required test is missing or a Rust test is ignored. Tests in state `todo` are always listed, also
when a Rust test matches, but only `--complete` fails on them. The port of the whole release needs `check --complete` to pass.

Exclusions need a written reason: <tree>\t<pkg>\t<file>\t<GoTest>\t<reason>.
"""
import collections, json, os, re, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REF = os.path.expanduser(os.environ.get("VM_REF", "~/esmetrics-ref/VictoriaMetrics"))
REFS = {"single": REF, "cluster": os.path.expanduser(os.environ.get("VM_REF_CLUSTER", REF + "-cluster"))}
MANIFEST, EXCL = f"{ROOT}/docs/tests/go_tests.tsv", f"{ROOT}/docs/tests/exclusions.tsv"
PREFIX = "github.com/VictoriaMetrics/VictoriaMetrics/"

# The tests of these packages and of everything they depend on are in scope.
SCOPE = {
    "single": ["./app/" + app for app in ("victoria-metrics", "vmagent", "vmalert", "vmalert-tool", "vmauth", "vmbackup",
                                          "vmrestore", "vmctl")],
    "cluster": ["./app/vminsert", "./app/vmselect", "./app/vmstorage"],
}
# The part of the scope whose port is done, with all the dependencies.
FINISHED = {"single": ["./app/victoria-metrics"], "cluster": SCOPE["cluster"]}
# The Rust packages which are compiled for one of the trees only.
PRODUCTS = {
    "single": {"vm-storage", "vm-promql", "vm-graphite", "vm-app-storage", "vm-app-select", "vm-app-insert", "victoria-metrics"},
    "cluster": {"vm-storage-cluster", "vm-promql-cluster", "vm-graphite-cluster", "vm-rpc", "vmstorage", "vminsert", "vmselect"},
}

Test = collections.namedtuple("Test", "tree pkg file name state hash")


def norm(name):
    return re.sub(r"[^a-z0-9]", "", name.lower())


def packages(tree, patterns):
    if not patterns:
        return []
    out = subprocess.run(["go", "list", "-deps", *patterns], cwd=REFS[tree], check=True, stdout=subprocess.PIPE, text=True)
    return [p[len(PREFIX):] for p in out.stdout.split() if p.startswith(PREFIX)]


def go_tests(dirs):
    """Returns (index in dirs, file, test, hash) for every test."""
    source = f"{ROOT}/tools/go_test_sources/main.go"
    out = subprocess.run(["go", "run", source, *dirs], check=True, stdout=subprocess.PIPE, text=True).stdout
    index = {d: i for i, d in enumerate(dirs)}
    rows = [line.split("\t") for line in out.splitlines()]
    return [(index[d], *rest) for d, *rest in rows]


def package_code(tree, pkg):
    """The contents of the Go files of the package without tests."""
    path = os.path.join(REFS[tree], pkg)
    if not os.path.isdir(path):
        return None
    files = [f for f in os.listdir(path) if f.endswith(".go") and not f.endswith("_test.go")]
    return {f: open(os.path.join(path, f), "rb").read() for f in files}


def gen():
    tests = []
    for tree in REFS:
        pkgs, finished = packages(tree, SCOPE[tree]), set(packages(tree, FINISHED[tree]))
        for i, file, name, digest in go_tests([os.path.join(REFS[tree], p) for p in pkgs]):
            tests.append(Test(tree, pkgs[i], file, name, "required" if pkgs[i] in finished else "todo", digest))
    mql = os.path.expanduser("~/esmetrics-ref/ext/metricsql")
    pkgs = {"metricsql": mql, "metricsql/binaryop": f"{mql}/binaryop"}
    rows = go_tests(list(pkgs.values()))
    if not any(i == 0 for i, *_ in rows):
        sys.exit(f"metricsql module with tests not found: {mql!r} (vendored copies have no tests)")
    tests += [Test("single", list(pkgs)[i], file, name, "required", digest) for i, file, name, digest in rows]

    required = {t[1:4] + (t.hash,) for t in tests if t.tree == "single" and t.state == "required"}
    same_code = {p: package_code("single", p) == package_code("cluster", p) for p in {t.pkg for t in tests if t.tree == "cluster"}}
    tests = [t._replace(state="required") if t.tree == "cluster" and same_code[t.pkg] and t[1:4] + (t.hash,) in required
             else t for t in tests]
    with open(MANIFEST, "w") as fh:
        fh.writelines("\t".join(t) + "\n" for t in sorted(tests, key=lambda t: (t.tree != "single", t)))
    for (tree, state), n in sorted(collections.Counter((t.tree, t.state) for t in tests).items()):
        print(f"{n:5} {tree:8} {state}")


def rust_tests(*args):
    """Returns the package and the path of every test."""
    profile = [] if "--debug" in sys.argv else ["--release"]
    cargo = ["cargo", "test", "--workspace", *profile, "--no-run", "--message-format=json-render-diagnostics"]
    out = subprocess.run(cargo, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if out.returncode:
        sys.exit(out.stderr[-4000:])
    tests = []
    for message in map(json.loads, out.stdout.splitlines()):
        if not message.get("executable") or not message["profile"]["test"]:
            continue
        # The manifest is <package>/Cargo.toml, and the directories have the names of the packages.
        package, target = os.path.basename(os.path.dirname(message["manifest_path"])), message["target"]
        prefix = target["name"] + "::" if "test" in target["kind"] else ""
        listed = subprocess.run([message["executable"], "--list", "--format=terse", *args], cwd=os.path.dirname(message["manifest_path"]),
                                check=True, stdout=subprocess.PIPE, text=True).stdout
        tests += [(package, prefix + l.rsplit(": ", 1)[0]) for l in listed.splitlines() if l.endswith(": test")]
    return tests


def read_exclusions(tests):
    excluded = {}
    for line in open(EXCL):
        if line.strip() and not line.startswith("#"):
            *key, reason = line.rstrip("\n").split("\t", 4)
            if len(key) != 4 or not reason.strip():
                sys.exit(f"invalid exclusion: {line!r}")
            excluded[tuple(key)] = reason
    unknown = excluded.keys() - {t[:4] for t in tests if t.state == "required"}
    if unknown:
        sys.exit(f"exclusions for tests which aren't required: {sorted(unknown)}")
    return excluded


def match(tests, rust):
    """Assigns Rust tests to Go tests. Returns the Go tests without one, and those which share one."""
    have = collections.defaultdict(list)
    for package, path in rust:
        *modules, name = path.split("::")
        have[norm(name.removeprefix("test_"))].append((package, {norm(m) for m in modules}))
    single = collections.defaultdict(set)
    for t in tests:
        if t.tree == "single":
            single[t.pkg, t.name].add(t.hash)

    def fits(leaf, tree, differs, package, modules):
        if leaf not in modules or package in PRODUCTS["cluster" if tree == "single" else "single"]:
            return False
        is_for_cluster = package in PRODUCTS["cluster"] or "clustertree" in modules
        return is_for_cluster if differs else "clustertree" not in modules or tree == "cluster"

    # Go tests which can match the same Rust tests, by the source of the test.
    groups = collections.defaultdict(lambda: collections.defaultdict(list))
    for t in tests:
        twins = single.get((t.pkg, t.name))
        differs = t.tree == "cluster" and twins is not None and t.hash not in twins
        groups[norm(os.path.basename(t.pkg)), norm(t.name.removeprefix("Test")), t.tree, differs][t.hash].append(t)
    missing, shared = [], []
    for (leaf, name, tree, differs), by_hash in groups.items():
        n_rust = sum(fits(leaf, tree, differs, *found) for found in have.get(name, ()))
        # Required tests come first, so a test in state todo never takes the Rust test of a required one.
        bodies = sorted(by_hash.values(), key=lambda ts: min(t.state for t in ts))
        shared += [ts for ts in bodies[:n_rust] if len(ts) > 1]
        missing += [t for ts in bodies[n_rust:] for t in ts]
    return missing, shared


def report(title, tests):
    verbose = "-v" in sys.argv
    by_pkg = collections.defaultdict(list)
    for t in tests:
        by_pkg[t.tree, t.pkg].append(t.name)
    for (tree, pkg), names in sorted(by_pkg.items(), key=lambda kv: (kv[0][0] != "single", -len(kv[1]), kv[0])):
        print(f"{len(names):4} {title}  {tree:7} {pkg}" + ("\n       " + "\n       ".join(names) if verbose else ""))


def check():
    tests = [Test(*l.rstrip("\n").split("\t")) for l in open(MANIFEST)]
    excluded = read_exclusions(tests)
    missing, shared = match([t for t in tests if t[:4] not in excluded], rust_tests())
    ignored = rust_tests("--ignored")
    todo = [t for t in tests if t.state == "todo"]
    required = [t for t in tests if t.state == "required"]
    missing_required = [t for t in missing if t.state == "required"]
    report("todo", todo)
    report("missing", missing_required)
    for ts in shared:
        print(f"{ts[0].tree}: {len(ts)} Go tests with the same source share a Rust test: {', '.join(f'{t.pkg}/{t.file}:{t.name}' for t in ts)}")
    for tree in REFS:
        n = [sum(t.tree == tree for t in ts) for ts in (required, missing_required, todo)]
        n_excluded = sum(key[0] == tree for key in excluded)
        print(f"{tree}: ported {n[0] - n[1] - n_excluded}/{n[0]} required tests, excluded {n_excluded}, missing {n[1]}, todo {n[2]}")
    matched = len(todo) - sum(t.state == "todo" for t in missing)
    print(f"ignored {len(ignored)}; {matched} todo tests match a Rust test by name, which doesn't show that they are ported")
    sys.exit(1 if missing_required or ignored or (todo and "--complete" in sys.argv) else 0)


if __name__ == "__main__":
    commands = {"gen": gen, "check": check}
    if len(sys.argv) < 2 or sys.argv[1] not in commands or set(sys.argv[2:]) - {"-v", "--complete", "--debug"}:
        sys.exit(__doc__)
    commands[sys.argv[1]]()
