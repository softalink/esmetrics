#!/usr/bin/env python3
"""Generate THIRD_PARTY_LICENSES.txt: the licenses of everything the programs are translated from, embed or link.

  third_party_licenses.py > THIRD_PARTY_LICENSES.txt

Needs the Go sources (VM_REF), the crates in the cargo registry, and access to registry.npmjs.org for the packages bundled
into the prebuilt web interface. Run it after changing dependencies.
"""
import base64, collections, hashlib, io, json, os, re, subprocess, sys, tarfile, urllib.request

sys.dont_write_bytecode = True  # keeps the source tree clean
from upstream import HOME, VERSION

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REF = os.path.expanduser(os.environ.get("VM_REF", f"{HOME}/VictoriaMetrics"))
EXT = os.path.join(os.path.dirname(REF), "ext")
TARGETS = ["x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc"]
LICENSE_FILE = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense)([-_.].*)?$", re.I)


def read(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        return f.read()


def license_files(root):
    """License files of the crate, including those of the C libraries inside it."""
    for path, dirs, files in os.walk(root):
        dirs[:] = sorted(d for d in dirs if path.count(os.sep) - root.count(os.sep) < 2)
        yield from (os.path.join(path, f) for f in sorted(files) if LICENSE_FILE.match(f))


def linked_crates():
    out = subprocess.run(["cargo", "metadata", "--locked", "--format-version=1", *(f"--filter-platform={t}" for t in TARGETS)],
                         cwd=ROOT, check=True, capture_output=True, text=True).stdout
    meta = json.loads(out)
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    is_program = lambda p: p["source"] is None and any("bin" in t["kind"] for t in p["targets"])
    queue = [p["id"] for p in packages.values() if is_program(p)]
    seen = set(queue)
    while queue:
        for dep in nodes[queue.pop()]["deps"]:
            is_linked = any(kind["kind"] is None for kind in dep["dep_kinds"])
            if is_linked and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                queue.append(dep["pkg"])
    return sorted((packages[i] for i in seen if packages[i]["source"]), key=lambda p: (p["name"], p["version"]))


def npm_packages():
    """The runtime dependencies of the web interface. The build tool vite isn't in the bundle, but rolldown's helpers are."""
    lock = json.loads(read(f"{REF}/app/vmui/packages/vmui/package-lock.json"))["packages"]
    queue = [f"node_modules/{name}" for name in lock[""]["dependencies"] if name != "vite"]
    seen = set(queue)
    while queue:
        path = queue.pop()
        for name in lock[path].get("dependencies", {}):
            nested = f"{path}/node_modules/{name}"
            dep = nested if nested in lock else f"node_modules/{name}"
            if dep not in seen:
                seen.add(dep)
                queue.append(dep)
    seen.add("node_modules/rolldown")
    return [(path.rsplit("node_modules/", 1)[1], lock[path]) for path in sorted(seen)]


def npm_license(name, package):
    with urllib.request.urlopen(package["resolved"], timeout=60) as r:
        data = r.read()
    algorithm, digest = package["integrity"].split("-", 1)
    if base64.b64encode(hashlib.new(algorithm, data).digest()).decode() != digest:
        sys.exit(f"unexpected content of {package['resolved']}")
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        for member in tar.getmembers():
            if member.isfile() and member.name.count("/") == 1 and LICENSE_FILE.match(os.path.basename(member.name)):
                yield tar.extractfile(member).read().decode("utf-8", "replace")


def main():
    used_by = collections.OrderedDict()
    missing = []

    def add(name, texts):
        texts = [t.strip().replace("\r\n", "\n") for t in texts]
        if not texts:
            missing.append(name)
        for text in texts:
            users = used_by.setdefault(text, [])
            if name not in users:
                users.append(name)

    add(f"VictoriaMetrics {VERSION} (Apache-2.0)", [read(f"{REF}/LICENSE")])
    add("metricsql (Apache-2.0)", [read(f"{EXT}/metricsql/LICENSE")])
    add("VictoriaLogs (Apache-2.0)", [read(f"{REF}/vendor/github.com/VictoriaMetrics/VictoriaLogs/LICENSE")])
    add("metrics (MIT)", [read(f"{EXT}/metrics/LICENSE")])
    add("fastcache (MIT)", [read(f"{EXT}/fastcache/LICENSE")])
    for name in ("fastjson", "histogram", "quicktemplate"):
        add(f"{name} (MIT)", [read(f"{REF}/vendor/github.com/valyala/{name}/LICENSE")])
    for name, module, files in (("Prometheus (Apache-2.0)", "prometheus/prometheus", ("NOTICE", "LICENSE")),
                                ("InfluxDB client (MIT)", "influxdata/influxdb", ("LICENSE",)),
                                ("urfave/cli (MIT)", "urfave/cli/v2", ("LICENSE",)),
                                ("ulid (Apache-2.0)", "oklog/ulid/v2", ("LICENSE",)),
                                ("pb (BSD-3-Clause)", "cheggaaa/pb/v3", ("LICENSE",))):
        add(name, [read(f"{REF}/vendor/github.com/{module}/{file}") for file in files])
    # The same text as in the Go distribution.
    add("Go standard library (BSD-3-Clause)", [read(f"{REF}/vendor/golang.org/x/sys/LICENSE")])
    mit = read(f"{EXT}/metrics/LICENSE")
    terms = mit[mit.index("Permission is hereby granted"):]
    for path in ("vm-http/static/css/bootstrap.min.css", "vm-alert/static/js/bootstrap.bundle.min.js"):
        head = read(f"{ROOT}/crates/{path}")[:1000]
        version = re.search(r"Bootstrap (v[0-9.]+)", head)[1]
        copyright = "\n".join(re.findall(r"^ +\* (Copyright .*)$", head, re.M))
        add(f"Bootstrap {version} (MIT)", [f"The MIT License (MIT)\n\n{copyright}\n\n{terms}"])
    for name, package in npm_packages():
        add(f"{name} {package['version']} ({package.get('license', 'see below')}), npm", npm_license(name, package))
    for p in linked_crates():
        texts = [read(f) for f in license_files(os.path.dirname(p["manifest_path"]))]
        add(f"{p['name']} {p['version']} ({p['license']}), crate", texts)

    print("Licenses of the works which esmetrics is translated from, embeds or links, see NOTICE.")
    print("Generated by tools/third_party_licenses.py.")
    if missing:
        print("\nThe following packages don't contain a license text; the license they declare is in parentheses:")
        print("\n".join(f"- {name}" for name in missing))
    for text, users in used_by.items():
        print("\n" + "=" * 100 + "\n" + "\n".join(users) + "\n" + "-" * 100 + "\n" + text)


main()
