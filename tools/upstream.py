#!/usr/bin/env python3
"""Follow VictoriaMetrics: `master` here is the port of its branches `master` and `cluster`, and a tag is the port of its tag. See docs/UPGRADING.md.

  upstream.py next [target]     print the version to port next, its commits in the single-node and in the cluster tree, and the commit of this repository
                                to start from; nothing if all is ported. A target is a release, or `master`
  upstream.py accept <branch>   make a finished port official: move `master` to it, and create the tags of a release
  upstream.py home              print the reference directory of the ported version
  upstream.py fetch [version]   create the reference directory of a version (default: the ported one)
  upstream.py begin <version>   start the port of a version in this working tree: fetch it, change the version, copy the web
                                interface, regenerate docs/tests/go_tests.tsv, and write the list of the work to docs/upgrades/<version>.md
  upstream.py open [version]    print the open items of this list; exit with 1 if there are any

The file UPSTREAM has the ported version and its two upstream commits. Between releases the version is the one of `git describe`, such as
v1.159.0-12-gdc941f10. Its reference directory is ~/esmetrics-ref/<version> ($ESMETRICS_REF overrides the parent). All the
tools take the Go sources and the official programs from there, so a branch is never compared with the wrong version.

`fetch` and `begin` need --single COMMIT --cluster COMMIT for a version which isn't a release. The official programs are then built from the sources.
"""
import argparse, collections, hashlib, json, os, re, shutil, stat, subprocess, sys, tarfile, time, urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BASE = os.path.abspath(os.path.expanduser(os.environ.get("ESMETRICS_REF", "~/esmetrics-ref")))
PIN = f"{ROOT}/UPSTREAM"


def parse_pin(text):
    """Returns the version and its commits by tree. The first version of this file had no commits."""
    version, *commits = text.splitlines()
    return version, dict(line.split() for line in commits)


with open(PIN) as f:
    VERSION, COMMITS = parse_pin(f.read())
HOME = f"{BASE}/{VERSION}"

# Ported as a whole, so there is no list of the work.
FIRST_VERSION = "v1.159.0"

REPO = "VictoriaMetrics/VictoriaMetrics"
GITHUB = os.environ.get("UPSTREAM_GIT", f"https://github.com/{REPO}")
# The trees of the reference directory, and the suffix of their tags.
TREES = {"single": ("VictoriaMetrics", ""), "cluster": ("VictoriaMetrics-cluster", "-cluster")}
# Modules which are ported, too. The vendored copies have no tests.
PORTED_MODULES = ["metricsql", "metrics", "fastcache"]
# Without it, a dead connection would block an unattended upgrade forever.
STALL_LIMIT = ["-c", "http.lowSpeedLimit=1000", "-c", "http.lowSpeedTime=120"]
# Shared by all the versions: benchmark data, results and tools.
SHARED = ["data", "work", "bin"]
CLUSTER_APPS = ["vminsert", "vmselect", "vmstorage"]
UTILS = ["vmagent", "vmalert", "vmalert-tool", "vmauth", "vmbackup", "vmctl", "vmrestore"]
CHANGELOG = "docs/victoriametrics/changelog"
VMUI = "app/vmselect/vmui"
# Changes of only these files need no decision. The prebuilt files of app/vmui are in VMUI.
NO_CODE = {".github", "app/vmui", "dashboards", "deployment", "docs", "package"}
# Where the ported version is mentioned as such. Everything else is history, or names the version of a measurement.
MENTIONS = {
    "NOTICE": ["derivative work of VictoriaMetrics {}"],
    "README.md": ["VictoriaMetrics) {} to Rust", "directories of Go {} can", "and Go {} can"],
    "docs/DESIGN.md": ["VictoriaMetrics {} single-node, ported", "(tag {})", "and Go {} opens"],
    "THIRD_PARTY_LICENSES.txt": ["VictoriaMetrics {} (Apache-2.0)"],
}


def run(*cmd, cwd=None, env=None):
    p = subprocess.run(cmd, cwd=cwd, env=env and os.environ | env, stdout=subprocess.PIPE, text=True)
    if p.returncode:
        sys.exit(f"`{' '.join(cmd)}` failed with exit code {p.returncode}")
    return p.stdout


def number(version):
    """The version as a tuple, or None for release candidates and tags of other products."""
    m = re.fullmatch(r"v(\d+)\.(\d+)\.(\d+)", version)
    return m and tuple(map(int, m.groups()))


def archives(version):
    return [f"{name}-linux-amd64-{version}{suffix}" for name, suffix in
            (("victoria-metrics", ""), ("victoria-metrics", "-cluster"), ("vmutils", ""))]


def http_get(url):
    with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "release-check"}), timeout=300) as r:
        return r.read()


# --- What to port next

GRAPH = f"{BASE}/upstream.git"
# A tag appears some days before its release. After this time it is ported without the official programs.
RELEASE_DELAY = 7 * 24 * 3600


def graph(*args):
    return run("git", *args, cwd=GRAPH).strip()


def is_ancestor(a, b, cwd=GRAPH):
    return subprocess.run(["git", "merge-base", "--is-ancestor", a, b], cwd=cwd).returncode == 0


def fetch_graph():
    """Fetches the upstream commits since the first port without their files. Returns the releases with a public cluster version, the older lines
    of the enterprise version have none."""
    if not os.path.isdir(GRAPH):
        run("git", "init", "-q", "--bare", GRAPH)
    found = {line.split("refs/tags/")[1] for line in run("git", "ls-remote", "--tags", "--refs", GITHUB, "v*").splitlines()}
    tags = [t for t in found if number(t) and number(t) >= number(FIRST_VERSION) and f"{t}-cluster" in found]
    refs = ["+refs/heads/master:refs/heads/master", "+refs/heads/cluster:refs/heads/cluster"]
    refs += [f"+refs/tags/{t}{suffix}:refs/tags/{t}{suffix}" for t in tags for _, suffix in TREES.values()]
    run("git", *STALL_LIMIT, "fetch", "-q", "--no-tags", "--filter=tree:0", "--shallow-since=2026-12-01", GITHUB, *refs, cwd=GRAPH)
    return sorted(tags, key=number)


def released(version):
    """Whether all the needed files of the release are there."""
    releases = json.loads(http_get(f"https://api.github.com/repos/{REPO}/releases?per_page=100"))
    needed = {f"{a}{ext}" for a in archives(version) for ext in (".tar.gz", "_checksums.txt")}
    return any(r["tag_name"] == version and not r["draft"] and not r["prerelease"] and needed <= {a["name"] for a in r["assets"]} for r in releases)


def ported():
    """The finished ports: (commit of this repository, upstream commit of the single-node tree)."""
    here = lambda *args: run("git", *args, cwd=ROOT).split()
    # The last commit before UPSTREAM changes is the finished port of the version before.
    changes = here("log", "--first-parent", "--format=%H", "master", "--", "UPSTREAM")
    # The first of equal ports is used. Tags beside `master` were made after `master` passed their version, so they have newer fixes than its commit.
    # For the other tags, `master` can have fixes made after the tag.
    beside = [t for t in here("tag") if number(t) and not is_ancestor(t, "master", ROOT)]
    commits = ["master", *beside, *(f"{c}^" for c in changes[:-1])]
    result = []
    for commit in commits:
        version, trees = parse_pin(run("git", "show", f"{commit}:UPSTREAM", cwd=ROOT))
        result.append((run("git", "rev-parse", f"{commit}^{{commit}}", cwd=ROOT).strip(), trees.get("single") or graph("rev-parse", f"{version}^{{commit}}")))
    return result


def next_port(target):
    """Returns (version, commit in the single-node tree, commit in the cluster tree, commit here to start from), or None."""
    tags, ports = fetch_graph(), ported()
    own_tags = set(run("git", "tag", cwd=ROOT).split())
    pinned = ports[0][1]
    commits = lambda name: tuple(graph("rev-parse", f"{ref}^{{commit}}") for ref in ((name, f"{name}-cluster") if number(name) else ("master", "cluster")))
    version = None
    for tag in tags if target is None else [target] if number(target) else []:
        if tag in own_tags or tag not in tags:
            continue
        if not released(tag) and time.time() - int(graph("log", "-1", "--format=%ct", tag)) < RELEASE_DELAY:
            print(f"waiting for the files of the release {tag}", file=sys.stderr)
            return None
        version = tag
        break
    if number(target or "") and not version:
        sys.exit(f"{target} is ported already" if target in own_tags else f"{target} isn't a release to port: only those since {FIRST_VERSION} with a public cluster version are")
    single, cluster = commits(version or "master")
    if not version:
        if single == pinned:
            return None
        version = graph("describe", "--tags", "--abbrev=8", "--exclude=*-cluster", single)
    # The nearest finished port before it. For most versions this is `master`.
    starts = [(int(graph("rev-list", "--count", f"{commit}..{single}")), i) for i, (_, commit) in enumerate(ports) if is_ancestor(commit, single)]
    if not starts:
        sys.exit(f"no ported version is an ancestor of {version}")
    return version, single, cluster, ports[min(starts)[1]][0]


def accept(branch):
    here = lambda *args: run("git", *args, cwd=ROOT).strip()
    fetch_graph()
    commit = here("rev-parse", f"{branch}^{{commit}}")
    version, trees = parse_pin(here("show", f"{commit}:UPSTREAM"))
    previous, current = parse_pin(here("show", "master:UPSTREAM"))
    # A release which appears after `master` passed it, or a point release of an older line, gets only its tags.
    if is_ancestor(current["single"], trees["single"]):
        if not is_ancestor("master", commit, ROOT):
            sys.exit(f"master has commits which {branch} lacks; merge master into {branch} and run the gates again")
        if here("symbolic-ref", "--short", "HEAD") == "master":
            here("merge", "-q", "--ff-only", commit)
        else:
            here("fetch", "-q", ".", f"{commit}:refs/heads/master")
        print(f"master is at {version}")
    if number(version):
        for _, suffix in TREES.values():
            here("tag", "-a", "-m", f"Rust port of VictoriaMetrics {version}{suffix}", f"{version}{suffix}", commit)
        print(f"created the tags {version} and {version}-cluster")
    # The version which `master` left isn't needed any more if it was between releases. `fetch` can create the directory again.
    if not number(previous) and previous != version and here("show", "master:UPSTREAM").startswith(f"{version}\n") and os.path.isdir(f"{BASE}/{previous}"):
        shutil.rmtree(f"{BASE}/{previous}")
        print(f"removed the reference directory of {previous}")


# --- The reference directory

def git_fetch(path, ref):
    run("git", *STALL_LIMIT, "fetch", "-q", "--no-tags", "--depth=1", "origin", ref, cwd=path)


def fetch_tree(path, ref):
    run("git", "init", "-q", path)
    run("git", "remote", "add", "origin", GITHUB, cwd=path)
    git_fetch(path, ref)
    run("git", "-c", "advice.detachedHead=false", "checkout", "-q", "FETCH_HEAD", cwd=path)


def fetch_archive(version, name):
    """Returns the path of a verified archive of the release. The archives of all the versions are in one directory."""
    path = f"{BASE}/release/{name}.tar.gz"
    os.makedirs(os.path.dirname(path), exist_ok=True)
    url = f"https://github.com/{REPO}/releases/download/{version}/{name}"
    sums = dict(reversed(line.split()) for line in http_get(f"{url}_checksums.txt").decode().splitlines())
    if not os.path.exists(path):
        with open(f"{path}.partial", "wb") as f:
            f.write(http_get(f"{url}.tar.gz"))
        os.rename(f"{path}.partial", path)
    with open(path, "rb") as f:
        if hashlib.sha256(f.read()).hexdigest() != sums[f"{name}.tar.gz"]:
            sys.exit(f"wrong checksum: {path}")
    return path


def extract(archive, directory):
    os.makedirs(directory, exist_ok=True)
    with tarfile.open(archive) as t:
        t.extractall(directory, filter="data")


def fetch_programs(home, version):
    single, cluster, utils = archives(version)
    extract(fetch_archive(version, single), f"{home}/release")
    for name in (cluster, utils):
        extract(fetch_archive(version, name), f"{home}/release/{name}")


def build_programs(home, version):
    """Builds what `fetch_programs` downloads."""
    single, cluster, utils = archives(version)
    targets = [("VictoriaMetrics", "victoria-metrics", "")]
    targets += [("VictoriaMetrics", app, utils) for app in UTILS]
    targets += [("VictoriaMetrics-cluster", app, cluster) for app in CLUSTER_APPS]
    for tree, app, directory in targets:
        tag = version + TREES["cluster" if app in CLUSTER_APPS else "single"][1]
        info = f"-X github.com/{REPO}/lib/buildinfo.Version={app}-20260101-000000-tags-{tag}"
        run("go", "build", "-mod=vendor", "-ldflags", info, "-o", f"{home}/release/{directory}/{app}-prod", f"./app/{app}", cwd=f"{home}/{tree}")


def legacy_versions(home):
    """The old releases which the integration tests need, from the names of their variables."""
    found = set()
    for tree, _ in TREES.values():
        for path, _, files in os.walk(f"{home}/{tree}/apptest"):
            for name in files:
                if name.endswith(".go"):
                    with open(os.path.join(path, name)) as f:
                        found |= set(re.findall(r"VM(?:SINGLE|STORAGE)_V(\d+)_(\d+)_(\d+)_PATH", f.read()))
    return sorted("v" + ".".join(v) for v in found)


def required_modules(tree):
    """The direct dependencies in go.mod with their versions."""
    with open(f"{tree}/go.mod") as f:
        return dict(re.findall(r"^(?:require )?\s*([\w./-]+\.[\w./-]+) (v\S+)$", f.read(), re.M))


def fetch_module(home, name):
    path = f"github.com/VictoriaMetrics/{name}"
    version = required_modules(f"{home}/VictoriaMetrics")[path]
    # The go.mod of the tree would forbid the download, since it has a vendor directory.
    source = json.loads(run("go", "mod", "download", "-json", f"{path}@{version}", cwd=BASE, env={"GOFLAGS": "-mod=mod"}))["Dir"]
    target = f"{home}/ext/{name}"
    shutil.copytree(source, target)
    for directory, _, files in os.walk(target):
        for p in [directory, *(os.path.join(directory, f) for f in files)]:
            os.chmod(p, os.stat(p).st_mode | stat.S_IWUSR)


def fetch(version, refs):
    home = f"{BASE}/{version}"
    if os.path.exists(home):
        for tree, (directory, _) in TREES.items():
            if refs and refs[tree] != run("git", "rev-parse", "HEAD", cwd=f"{home}/{directory}").strip():
                sys.exit(f"{home} has other commits; delete it to fetch these")
        return home
    if not number(version) and not refs:
        sys.exit(f"{version} isn't a release, so it needs --single and --cluster")
    partial = f"{home}.partial"
    shutil.rmtree(partial, ignore_errors=True)
    os.makedirs(partial)
    for tree, (directory, suffix) in TREES.items():
        print(f"fetching {directory} at {refs.get(tree) or version + suffix}", flush=True)
        fetch_tree(f"{partial}/{directory}", refs.get(tree) or f"refs/tags/{version}{suffix}")
        # Downloads the toolchain of go.mod if it is newer. The tests run without access to the network.
        print(run("go", "version", cwd=f"{partial}/{directory}").strip(), flush=True)
    for name in PORTED_MODULES:
        fetch_module(partial, name)
    print("fetching the programs", flush=True)
    (fetch_programs if number(version) and released(version) else build_programs)(partial, version)
    for old in legacy_versions(partial):
        for name in archives(old)[:2]:
            extract(fetch_archive(old, name), f"{partial}/release/{name}")
    for name in SHARED:
        os.makedirs(f"{BASE}/{name}", exist_ok=True)
        os.symlink(f"../{name}", f"{partial}/{name}")
    os.rename(partial, home)
    print(f"created {home}")
    return home


# --- The start of a port

def replace_in(path, pairs):
    with open(path) as f:
        old = f.read()
    new = old
    for a, b in pairs:
        if a not in new:
            sys.exit(f"{path} doesn't contain {a!r}")
        new = new.replace(a, b)
    with open(path, "w") as f:
        f.write(new)


def bump(old, new, commits):
    for path in run("git", "grep", "-lF", "-e", f"-tags-{old}", "--", "crates", cwd=ROOT).split():
        replace_in(f"{ROOT}/{path}", [(f"-tags-{old}", f"-tags-{new}")])
    for path, texts in MENTIONS.items():
        replace_in(f"{ROOT}/{path}", [(t.format(old), t.format(new)) for t in texts])
    with open(PIN, "w") as f:
        f.write(f"{new}\n" + "".join(f"{tree} {commit}\n" for tree, commit in commits.items()))


def tree_files(root):
    return sorted(os.path.relpath(os.path.join(d, f), root) for d, _, files in os.walk(root) for f in files)


def copy_vmui(home):
    """Replaces the prebuilt files of the web interface, whose names contain hashes of their contents."""
    crate = f"{ROOT}/crates/vm-app-select"
    source, target = f"{home}/VictoriaMetrics/{VMUI}", f"{crate}/vmui"
    shutil.rmtree(target)
    shutil.copytree(source, target)
    listing = f"{crate}/src/vmui/files.rs"
    with open(listing) as f:
        head = f.read().split("&[\n")[0]
    with open(listing, "w") as f:
        f.write(head + "&[\n" + "".join(f'    ("vmui/{p}", include_bytes!("../../vmui/{p}")),\n' for p in tree_files(source)) + "];\n")


def read_manifest():
    with open(f"{ROOT}/docs/tests/go_tests.tsv") as f:
        rows = [line.rstrip("\n").split("\t") for line in f]
    return {tuple(r[:4]): r[5] for r in rows}


def changed_tests(old, new):
    for key in sorted(old.keys() | new.keys()):
        if old.get(key) != new.get(key):
            yield ("added" if key not in old else "removed" if key not in new else "changed", *key, new.get(key))


def owner(path, packages):
    """The package which has the file in its directory or below it."""
    directory = os.path.dirname(path)
    while directory and directory not in packages:
        directory = os.path.dirname(directory)
    return directory


def scope(home, tree):
    """The packages which the ported programs consist of, and the modules with the versions in use, which go.mod may replace."""
    from test_manifest import PREFIX, SCOPE
    form = "{{.ImportPath}} {{with .Module}}{{.Path}} {{if .Replace}}{{.Replace.Path}}@{{.Replace.Version}}{{else}}{{.Version}}{{end}}{{end}}"
    lines = run("go", "list", "-deps", "-f", form, *SCOPE[tree], cwd=f"{home}/{TREES[tree][0]}").splitlines()
    pairs = [line.split(" ", 1) for line in lines]
    return {p[len(PREFIX):] for p, _ in pairs if p.startswith(PREFIX)}, dict(m.split(" ") for _, m in pairs if m.strip())


def tree_changes(old, home, tree):
    """Returns the changed files by package, those out of scope by directory, and the changed modules."""
    directory, _ = TREES[tree]
    path = f"{home}/{directory}"
    old_home = f"{BASE}/{old}"
    commit = run("git", "rev-parse", "HEAD", cwd=f"{old_home}/{directory}").strip()
    git_fetch(path, f"+{commit}:refs/tags/{old}")
    (old_packages, old_modules), (new_packages, new_modules) = scope(old_home, tree), scope(home, tree)
    packages = old_packages | new_packages
    changed, outside = collections.defaultdict(list), collections.Counter()
    for line in run("git", "diff", "--numstat", "--no-renames", commit, "HEAD", cwd=path).splitlines():
        added, removed, file = line.split("\t")
        pkg = owner(file, packages)
        # The dependencies have their own section.
        if file.startswith("vendor/") or file in ("go.mod", "go.sum"):
            continue
        # `begin` copies the web interface. The Makefiles of the programs only build packages and images.
        if file.startswith(f"{VMUI}/") or file.endswith("/Makefile") or not pkg:
            parts = file.split("/")
            outside["/".join(parts[:2 if parts[0] in ("app", "lib") else 1])] += 1
        else:
            changed[pkg].append(f"{os.path.relpath(file, pkg)} +{added} -{removed}")
    modules = {m: (old_modules.get(m, "none"), new_modules.get(m, "none")) for m in old_modules | new_modules
               if old_modules.get(m) != new_modules.get(m)}
    return changed, outside, modules


def changelog(tree):
    """All the entries of the changelog of a tree."""
    # The entries of past years move to files of their own.
    directory = f"{tree}/{CHANGELOG}"
    text = ""
    for name in ["CHANGELOG.md", *sorted((n for n in os.listdir(directory) if re.fullmatch(r"CHANGELOG_\d+\.md", n)), reverse=True)]:
        with open(f"{directory}/{name}") as f:
            text += f.read()
    return [re.sub(r"\s+", " ", e).strip() for e in re.findall(r"^(?:\* |(?=\*\*Update [Nn]ote))(.*)$", text, re.M)]


def go_version(home):
    with open(f"{home}/VictoriaMetrics/go.mod") as f:
        return re.search(r"^go (\S+)$", f.read(), re.M)[1]


def work_list(old, new, home, changes, entries, tests):
    lines = [f"# Upgrade from {old} to {new}", "",
             "Written by `tools/upstream.py begin`. Every item needs a decision: `[x]` ported, or `[-]` nothing to do, with the reason after `=>` at the end of the line.",
             "`tools/gates.sh` fails while an item is open.", ""]
    lines += ["## Packages", "",
              *(f"Changes of a tree: `git -C {home}/{directory} diff {old} HEAD -- <package>`" for directory, _ in TREES.values()), ""]
    for pkg in sorted(set().union(*(changed for changed, _, _ in changes.values()))):
        files = {tree: changes[tree][0].get(pkg, []) for tree in TREES}
        if files["single"] == files["cluster"]:
            lines.append(f"- [ ] `{pkg}` (both trees): {', '.join(files['single'])}")
        else:
            lines += [f"- [ ] `{pkg}` ({tree}): {', '.join(names)}" for tree, names in files.items() if names]
    lines += ["", "## Tests", ""]
    trees = collections.defaultdict(list)
    for kind, tree, pkg, file, name, digest in tests:
        trees[kind, pkg, file, name, digest].append(tree)
    lines += [f"- [ ] {kind} `{name}` in `{pkg}/{file}` ({' and '.join(where)})" for (kind, pkg, file, name, _), where in trees.items()]
    lines += ["", "## Dependencies", "", "Decide whether the change matters for the port: ported code, formats, or behaviour which users see.", ""]
    modules = changes["single"][2] | changes["cluster"][2]
    old_go, new_go = go_version(f"{BASE}/{old}"), go_version(home)
    if old_go != new_go:
        lines.append(f"- [ ] Go {old_go} -> {new_go}: fixes in the standard library, and `crates/vm-runtime/src/tz/zoneinfo.zip`")
    direct = required_modules(f"{BASE}/{old}/VictoriaMetrics").keys() | required_modules(f"{home}/VictoriaMetrics").keys()
    lines += [f"- [ ] `{m}` {a} -> {b}" for m, (a, b) in sorted(modules.items()) if m in direct]
    indirect = [f"`{m}` {a} -> {b}" for m, (a, b) in sorted(modules.items()) if m not in direct]
    lines += [f"- [ ] indirect: {', '.join(indirect)}"] if indirect else []
    lines += ["", "## Changelog", "", "A check from the other side: is every entry covered by the work above?", ""]
    lines += [f"- [ ] {entry}" for entry in entries]
    lines += ["", "## Out of scope", "", "Changed files which no ported program contains. Check that nothing here belongs to the port, such as a new program.", ""]
    for tree in TREES:
        outside = sorted(changes[tree][1].items())
        names = ", ".join(f"{d} {n}" for d, n in outside) or "none"
        lines.append(f"- [-] {tree}: {names} => no code of a program" if all(d in NO_CODE for d, _ in outside) else f"- [ ] {tree}: {names}")
    return "\n".join(lines) + "\n"


def list_path(version):
    return f"{ROOT}/docs/upgrades/{version}.md"


def begin(new, refs):
    if new == VERSION:
        sys.exit(f"{new} is the ported version")
    if run("git", "status", "--porcelain", cwd=ROOT):
        sys.exit("the working tree has uncommitted changes")
    fetch(VERSION, COMMITS if not number(VERSION) else {})
    home = fetch(new, refs)
    commits = {tree: run("git", "rev-parse", "HEAD", cwd=f"{home}/{directory}").strip() for tree, (directory, _) in TREES.items()}
    # What can fail comes before the first change of the working tree.
    changes = {tree: tree_changes(VERSION, home, tree) for tree in TREES}
    # An entry can be missing in one of the trees.
    entries = dict.fromkeys(e for tree, _ in TREES.values() for e in changelog(f"{home}/{tree}"))
    known = {e for tree, _ in TREES.values() for e in changelog(f"{BASE}/{VERSION}/{tree}")}
    entries = [e for e in entries if e not in known]
    old_tests = read_manifest()
    bump(VERSION, new, commits)
    copy_vmui(home)
    # The length of the version decides where the lines with it break.
    run("cargo", "fmt", "--all", cwd=ROOT)
    print(run(sys.executable, "tools/test_manifest.py", "gen", cwd=ROOT), end="")
    text = work_list(VERSION, new, home, changes, entries, changed_tests(old_tests, read_manifest()))
    os.makedirs(os.path.dirname(list_path(new)), exist_ok=True)
    with open(list_path(new), "w") as f:
        f.write(text)
    print(f"{text.count('- [ ]')} items in {os.path.relpath(list_path(new), ROOT)}")
    print("other places with the old version, which may need a change:")
    subprocess.run(["git", "grep", "-nIF", VERSION, "--", ":!docs/STATUS.md", ":!docs/upgrades", ":!*/vmui/*"], cwd=ROOT)


def open_items(version):
    """The undecided items."""
    if version == FIRST_VERSION:
        return []
    if not os.path.exists(list_path(version)):
        return [f"{list_path(version)} is missing"]
    with open(list_path(version)) as f:
        items = [line.rstrip("\n") for line in f if line.startswith("- [")]
    return [i for i in items if not i.startswith("- [x] ") and not re.match(r"- \[-\] .* => \S", i)]


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("command", choices=["next", "home", "fetch", "begin", "open", "accept"])
    p.add_argument("version", nargs="?")
    p.add_argument("--single", help="commit for the single-node tree")
    p.add_argument("--cluster", help="commit for the cluster tree")
    a = p.parse_args()
    if bool(a.single) != bool(a.cluster):
        p.error("--single and --cluster belong together")
    refs = {"single": a.single, "cluster": a.cluster} if a.single else {}
    if a.command == "next":
        print(*(next_port(a.version) or []))
    elif a.command == "accept":
        accept(a.version or p.error("accept needs a branch"))
    elif a.command == "home":
        if not os.path.isdir(HOME):
            sys.exit(f"{HOME} doesn't exist; create it with `tools/upstream.py fetch`")
        print(HOME)
    elif a.command == "fetch":
        fetch(a.version or VERSION, refs or (COMMITS if not a.version and not number(VERSION) else {}))
    elif a.command == "begin":
        begin(a.version or p.error("begin needs a version"), refs)
    else:
        items = open_items(a.version or VERSION)
        print("\n".join([*items, f"{len(items)} open items"]))
        sys.exit(1 if items else 0)


if __name__ == "__main__":
    main()
