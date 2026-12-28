#!/usr/bin/env python3
"""Follow the releases of VictoriaMetrics. See docs/UPGRADING.md for the whole workflow.

  upstream.py latest            print the newest upstream release with all the needed files, or the ported one if there is no newer one
  upstream.py home              print the reference directory of the ported version
  upstream.py fetch [version]   create the reference directory of a version (default: the ported one)
  upstream.py begin <version>   start the port of a newer version in this working tree: fetch it, change the version, copy the web
                                interface, regenerate docs/tests/go_tests.tsv, and write the list of the work to docs/upgrades/<version>.md
  upstream.py open [version]    print the open items of this list; exit with 1 if there are any

The ported version is in the file UPSTREAM. Its reference directory is ~/esmetrics-ref/<version> ($ESMETRICS_REF overrides the parent). All the
tools take the Go sources and the official programs from there, so a branch is never compared with the wrong version.

`fetch` and `begin` also take --single REF --cluster REF: refs of the upstream repository to use instead of the tags of a release. The official
programs are then built from these sources. This allows a rehearsal before a release; choose a version number which will never exist.
"""
import argparse, collections, hashlib, json, os, re, shutil, stat, subprocess, sys, tarfile, urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BASE = os.path.abspath(os.path.expanduser(os.environ.get("ESMETRICS_REF", "~/esmetrics-ref")))
PIN = f"{ROOT}/UPSTREAM"
with open(PIN) as f:
    VERSION = f.read().strip()
HOME = f"{BASE}/{VERSION}"

# Ported as a whole, so there is no list of the work.
FIRST_VERSION = "v1.159.0"

REPO = "VictoriaMetrics/VictoriaMetrics"
GITHUB = os.environ.get("UPSTREAM_GIT", f"https://github.com/{REPO}")
# The trees of the reference directory, and the suffix of their tags.
TREES = {"single": ("VictoriaMetrics", ""), "cluster": ("VictoriaMetrics-cluster", "-cluster")}
# Modules which are ported, too. The vendored copies have no tests.
PORTED_MODULES = ["metricsql", "metrics", "fastcache"]
# Shared by all the versions: benchmark data, results and tools.
SHARED = ["data", "work", "bin"]
CLUSTER_APPS = ["vminsert", "vmselect", "vmstorage"]
UTILS = ["vmagent", "vmalert", "vmalert-tool", "vmauth", "vmbackup", "vmctl", "vmrestore"]
CHANGELOG = "docs/victoriametrics/changelog"
VMUI = "app/vmselect/vmui"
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


def newest(releases, ported):
    """The newest complete release. Tags appear days before the release, and older lines get releases at the same time."""
    versions = [ported]
    for r in releases:
        assets = {a["name"] for a in r["assets"]}
        needed = {f"{a}{ext}" for a in archives(r["tag_name"]) for ext in (".tar.gz", "_checksums.txt")}
        if number(r["tag_name"]) and not r["draft"] and not r["prerelease"] and needed <= assets:
            versions.append(r["tag_name"])
    return max(versions, key=number)


def latest():
    return newest(json.loads(http_get(f"https://api.github.com/repos/{REPO}/releases?per_page=100")), VERSION)


# --- The reference directory

def git_fetch(path, ref):
    # Without the limits, a dead connection would block an unattended upgrade forever.
    run("git", "-c", "http.lowSpeedLimit=1000", "-c", "http.lowSpeedTime=120", "fetch", "-q", "--depth=1", "origin", ref, cwd=path)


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
        if refs:
            sys.exit(f"{home} exists already. Leave out the refs to use it, or delete it to fetch them again")
        return home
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
    (build_programs if refs else fetch_programs)(partial, version)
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


def bump(old, new):
    for path in run("git", "grep", "-lF", "-e", f"-tags-{old}", "--", "crates", cwd=ROOT).split():
        replace_in(f"{ROOT}/{path}", [(f"-tags-{old}", f"-tags-{new}")])
    for path, texts in MENTIONS.items():
        replace_in(f"{ROOT}/{path}", [(t.format(old), t.format(new)) for t in texts])
    with open(PIN, "w") as f:
        f.write(f"{new}\n")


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
    directory, suffix = TREES[tree]
    path = f"{home}/{directory}"
    tag = f"refs/tags/{old}{suffix}"
    git_fetch(path, f"+{tag}:{tag}")
    old_home = fetch(old, {})
    (old_packages, old_modules), (new_packages, new_modules) = scope(old_home, tree), scope(home, tree)
    packages = old_packages | new_packages
    changed, outside = collections.defaultdict(list), collections.Counter()
    for line in run("git", "diff", "--numstat", "--no-renames", tag, "HEAD", cwd=path).splitlines():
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


def changelog(tree, old):
    """The entries since the old version in the changelog of a tree. A snapshot has them below "tip"."""
    # The entries of past years move to files of their own.
    directory = f"{tree}/{CHANGELOG}"
    text = ""
    for name in ["CHANGELOG.md", *sorted((n for n in os.listdir(directory) if re.fullmatch(r"CHANGELOG_\d+\.md", n)), reverse=True)]:
        with open(f"{directory}/{name}") as f:
            text += f.read()
    text = text[text.index("\n## tip"):text.index(f"\n## [{old}]")]
    return [re.sub(r"\s+", " ", e).strip() for e in re.findall(r"^(?:\* |(?=\*\*Update [Nn]ote))(.*)$", text, re.M)]


def go_version(home):
    with open(f"{home}/VictoriaMetrics/go.mod") as f:
        return re.search(r"^go (\S+)$", f.read(), re.M)[1]


def work_list(old, new, home, changes, entries, tests):
    lines = [f"# Upgrade from {old} to {new}", "",
             "Written by `tools/upstream.py begin`. Every item needs a decision: `[x]` ported, or `[-]` nothing to do, with the reason after `=>` at the end of the line.",
             "`tools/gates.sh` fails while an item is open.", ""]
    lines += ["## Packages", "",
              *(f"Changes of a tree: `git -C {home}/{directory} diff {old}{suffix} HEAD -- <package>`" for directory, suffix in TREES.values()), ""]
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
        lines.append(f"- [ ] Go {old_go} -> {new_go}: fixes in the standard library, and `crates/vm-promql/src/gocompat/zoneinfo.zip`")
    direct = required_modules(f"{BASE}/{old}/VictoriaMetrics").keys() | required_modules(f"{home}/VictoriaMetrics").keys()
    lines += [f"- [ ] `{m}` {a} -> {b}" for m, (a, b) in sorted(modules.items()) if m in direct]
    indirect = [f"`{m}` {a} -> {b}" for m, (a, b) in sorted(modules.items()) if m not in direct]
    lines += [f"- [ ] indirect: {', '.join(indirect)}"] if indirect else []
    lines += ["", "## Changelog", "", "A check from the other side: is every entry covered by the work above?", ""]
    lines += [f"- [ ] {entry}" for entry in entries]
    lines += ["", "## Out of scope", "", "Changed files which no ported program contains. Check that nothing here belongs to the port, such as a new program.", ""]
    for tree in TREES:
        lines.append(f"- [ ] {tree}: " + (", ".join(f"{d} {n}" for d, n in sorted(changes[tree][1].items())) or "none"))
    return "\n".join(lines) + "\n"


def list_path(version):
    return f"{ROOT}/docs/upgrades/{version}.md"


def begin(new, refs):
    if not number(new) or number(new) <= number(VERSION):
        sys.exit(f"{new} isn't newer than the ported version {VERSION}")
    if run("git", "status", "--porcelain", cwd=ROOT):
        sys.exit("the working tree has uncommitted changes")
    fetch(VERSION, {})
    home = fetch(new, refs)
    # What can fail comes before the first change of the working tree.
    changes = {tree: tree_changes(VERSION, home, tree) for tree in TREES}
    # An entry can be missing in one of the trees.
    entries = list(dict.fromkeys(e for tree, _ in TREES.values() for e in changelog(f"{home}/{tree}", VERSION)))
    old_tests = read_manifest()
    bump(VERSION, new)
    copy_vmui(home)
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
    p.add_argument("command", choices=["latest", "home", "fetch", "begin", "open"])
    p.add_argument("version", nargs="?", default=VERSION)
    p.add_argument("--single", help="ref for the single-node tree")
    p.add_argument("--cluster", help="ref for the cluster tree")
    a = p.parse_args()
    if bool(a.single) != bool(a.cluster):
        p.error("--single and --cluster belong together")
    refs = {"single": a.single, "cluster": a.cluster} if a.single else {}
    if a.command == "latest":
        print(latest())
    elif a.command == "home":
        if not os.path.isdir(HOME):
            sys.exit(f"{HOME} doesn't exist; create it with `tools/upstream.py fetch`")
        print(HOME)
    elif a.command == "fetch":
        fetch(a.version, refs)
    elif a.command == "begin":
        begin(a.version, refs)
    else:
        items = open_items(a.version)
        print("\n".join([*items, f"{len(items)} open items"]))
        sys.exit(1 if items else 0)


if __name__ == "__main__":
    main()
