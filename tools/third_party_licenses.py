#!/usr/bin/env python3
"""Generate THIRD_PARTY_LICENSES.txt: the licenses of everything the programs are translated from, embed or link.

  third_party_licenses.py > THIRD_PARTY_LICENSES.txt

Needs the Go sources (VM_REF), the crates in the cargo registry, and access to registry.npmjs.org, static.crates.io and
raw.githubusercontent.com for what isn't there. Run it after changing dependencies or the version of Rust in the release workflow, and
after translating code of other works, which must be added here and to NOTICE.
"""
import base64, collections, hashlib, io, json, os, re, subprocess, sys, tarfile, urllib.request

sys.dont_write_bytecode = True  # keeps the source tree clean
from upstream import HOME, VERSION

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REF = os.path.expanduser(os.environ.get("VM_REF", f"{HOME}/VictoriaMetrics"))
EXT = os.path.join(os.path.dirname(REF), "ext")
TARGETS = ["x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc"]
LICENSE_FILE = re.compile(r"^((mit|apache)-)?(licen[cs]e|copying|copyright|notice|unlicense)([-_.].*)?$", re.I)
# The standard library of the version which builds the releases is linked into the programs.
RUST = re.search(r"RUST_VERSION: ([0-9.]+)", open(f"{ROOT}/.github/workflows/release.yml").read())[1]
RUST_SOURCE = f"https://raw.githubusercontent.com/rust-lang/rust/{RUST}"
STD_CRATES = {"addr2line", "adler2", "cfg-if", "gimli", "hashbrown", "libc", "memchr", "miniz_oxide", "object", "rustc-demangle"}


def read(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        return f.read()


def fetch(url):
    with urllib.request.urlopen(url, timeout=60) as r:
        return r.read()


def fetch_text(url):
    return fetch(url).decode("utf-8", "replace")


def license_files(root):
    """License files of the crate, including those of the C libraries inside it."""
    for path, dirs, files in os.walk(root):
        dirs.sort()
        # zstd is offered under BSD or GPLv2, and used under BSD.
        yield from (os.path.join(path, f) for f in sorted(files) if LICENSE_FILE.match(f) and not (f == "COPYING" and path.endswith("/zstd")))


def isc_notices(root):
    """The notices in the sources of a crate under the ISC license, whose LICENSE doesn't name all the authors."""
    notices, terms = set(), None
    for path, _, files in os.walk(root):
        for f in files:
            if f.endswith((".rs", ".c", ".h", ".inl", ".S", ".pl")):
                lines = read(os.path.join(path, f)).split("\n")[:40]
                head = "\n".join(re.sub(r"^\s*(//[/!]?|/?\*+/?|#) ?", "", line).strip() for line in lines)
                m = re.search(r"Permission to use, copy, modify, and(?:/or)? distribute this software for any\n.*?PERFORMANCE OF THIS SOFTWARE\.", head, re.S)
                if m:
                    terms = terms or m[0]
                    notices.update(re.findall(r"^(?:Portions )?Copyright (?:\(c\) )?\d{4}.*$", head[:m.start()], re.M))
    return "\n".join(sorted(notices)) + "\n\n" + terms


def archived_licenses(data):
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        return [tar.extractfile(m).read().decode("utf-8", "replace") for m in tar.getmembers()
                if m.isfile() and m.name.count("/") == 1 and LICENSE_FILE.match(os.path.basename(m.name))]


def std_licenses():
    """The parts of the Rust standard library which come from crates."""
    lock = fetch_text(f"{RUST_SOURCE}/library/Cargo.lock")
    for name, version, checksum in re.findall(r'name = "([^"]+)"\nversion = "([^"]+)"\nsource = [^\n]+\nchecksum = "([^"]+)"', lock):
        if name in STD_CRATES:
            data = fetch(f"https://static.crates.io/crates/{name}/{name}-{version}.crate")
            if hashlib.sha256(data).hexdigest() != checksum:
                sys.exit(f"unexpected content of {name} {version}")
            yield f"{name} {version}, in the Rust standard library", archived_licenses(data)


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
    """The runtime dependencies of the web interface, and the build tools vite and rolldown, whose helpers are in the bundle."""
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
    seen.update(("node_modules/rolldown", "node_modules/vite"))
    return [(path.rsplit("node_modules/", 1)[1], lock[path]) for path in sorted(seen)]


def npm_license(resolved, integrity):
    data = fetch(resolved)
    algorithm, digest = integrity.split("-", 1)
    if base64.b64encode(hashlib.new(algorithm, data).digest()).decode() != digest:
        sys.exit(f"unexpected content of {resolved}")
    # The rest of vite's file is about packages which only the build tool contains.
    return [text.split("\n# Licenses of bundled dependencies")[0] for text in archived_licenses(data)]


def uncomment(source, start, end):
    """The text of a comment from `start` to `end`."""
    text = source[source.index(start):]
    return re.sub(r"^// ?", "", text[:text.index(end) + len(end)], flags=re.M)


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
                                ("pb (BSD-3-Clause)", "cheggaaa/pb/v3", ("LICENSE",)),
                                ("Prometheus common (Apache-2.0)", "prometheus/common", ("NOTICE", "LICENSE")),
                                ("easyproto (Apache-2.0)", "VictoriaMetrics/easyproto", ("LICENSE",)),
                                ("opentelemetry-collector-contrib (Apache-2.0), units of metric names",
                                 "open-telemetry/opentelemetry-collector-contrib/processor/deltatocumulativeprocessor", ("LICENSE",)),
                                ("ewma (MIT)", "VividCortex/ewma", ("LICENSE",)),
                                ("doublestar (MIT)", "bmatcuk/doublestar/v4", ("LICENSE",)),
                                ("AWS SDK for Go v2 (Apache-2.0)", "aws/aws-sdk-go-v2", ("NOTICE.txt", "LICENSE.txt")),
                                ("smithy-go (Apache-2.0)", "aws/smithy-go", ("NOTICE", "LICENSE")),
                                ("Azure SDK for Go (MIT)", "Azure/azure-sdk-for-go/sdk/storage/azblob", ("LICENSE.txt",))):
        add(name, [read(f"{REF}/vendor/github.com/{module}/{file}") for file in files])
    add("yaml.v2 (Apache-2.0, parts MIT)", [read(f"{REF}/vendor/gopkg.in/yaml.v2/{file}") for file in ("NOTICE", "LICENSE", "LICENSE.libyaml")])
    add("google-api-go-client (BSD-3-Clause)", [read(f"{REF}/vendor/google.golang.org/api/LICENSE")])
    # These notices are in the translated files.
    xor = read(f"{ROOT}/crates/esmctl/src/tsdb/chunkenc/xor.rs")
    add("go-tsz (BSD-2-Clause), in Prometheus", [uncomment(xor, "// Copyright (c) 2015,2016 Damian Gryski", "SUCH DAMAGE.")])
    math = read(f"{ROOT}/crates/esm-promql/src/gocompat/math.rs")
    add("FreeBSD msun, in the Go standard library", [uncomment(math, "// Copyright (C) 1993 by Sun", "is preserved.")])
    add("Cephes Math Library, in the Go standard library", [uncomment(math, "// Cephes Math Library Release", "moshier@na-net.ornl.gov")])
    github = "https://raw.githubusercontent.com"
    add("graphite-web (Apache-2.0), the descriptions of the Graphite functions",
        ["Copyright 2008 Orbitz WorldWide", fetch_text(f"{github}/graphite-project/graphite-web/1.1.10/LICENSE")])
    mapping = f"{github}/DataDog/opentelemetry-mapping-go/48d52eeea60d28da2e14c154a24557c4d290c6e2"
    add("opentelemetry-mapping-go (Apache-2.0)", [fetch_text(f"{mapping}/{file}") for file in ("NOTICE", "LICENSE")])
    add("oauth2-proxy (MIT)", [fetch_text(f"{github}/oauth2-proxy/oauth2-proxy/6420aae79003dfb47885018856dd524342367dfc/LICENSE")])
    # The same text as in the Go distribution.
    add("Go standard library (BSD-3-Clause)", [read(f"{REF}/vendor/golang.org/x/sys/LICENSE")])
    mit = read(f"{EXT}/metrics/LICENSE")
    terms = mit[mit.index("Permission is hereby granted"):]
    for path in ("esm-http/static/css/bootstrap.min.css", "esm-alert/static/js/bootstrap.bundle.min.js"):
        head = read(f"{ROOT}/crates/{path}")[:1000]
        version = re.search(r"Bootstrap (v[0-9.]+)", head)[1]
        copyright = "\n".join(re.findall(r"^ +\* (Copyright .*)$", head, re.M))
        add(f"Bootstrap {version} (MIT)", [f"The MIT License (MIT)\n\n{copyright}\n\n{terms}"])
    npm = "https://registry.npmjs.org"
    add("@popperjs/core 2.11.8 (MIT), in Bootstrap", npm_license(
        f"{npm}/@popperjs/core/-/core-2.11.8.tgz", "sha512-P1st0aksCrn9sGZhp8GMYwBnQsbvAWsZAX44oXNNvLHGqAOcoVxmjZiohstwQ7SqKnbR47akdNi+uleWD8+g6A=="))
    add("normalize.css 8.0.1 (MIT), in Bootstrap", npm_license(
        f"{npm}/normalize.css/-/normalize.css-8.0.1.tgz", "sha512-qizSNPO93t1YUuUhP22btGOo3chcvDFqFaj2TRybP0DMxkHOCTYwp3n34fel4a31ORXy4m1Xq0Gyqpb5m33qIg=="))
    add("Bootstrap Icons 1.10.5 (MIT), icons of vmalert", npm_license(
        f"{npm}/bootstrap-icons/-/bootstrap-icons-1.10.5.tgz", "sha512-oSX26F37V7QV7NCE53PPEL45d7EGXmBgHG3pDpZvcRaKVzWMqIRL9wcqJUyEha1esFtM3NJzvmxFXDxjJYD0jQ=="))
    # Icons in the sources of the web interface, which don't name their origin.
    for name, holder in (("SVG Spinners (MIT), the icon 180-ring of the web interface, https://github.com/n3r4zzurr0/svg-spinners", "Utkarsh Verma"),
                         ("Siemens Industrial Experience Icons (MIT), the icon group of the web interface, https://github.com/siemens/ix-icons", "2022 Siemens AG")):
        add(name, [f"MIT License\n\nCopyright (c) {holder}\n\n{terms}"])
    add("Visual Studio Code Codicons (CC-BY-4.0), four icons of the web interface", [
        "The icons symbol-method, symbol-variable, symbol-enum and symbol-enum-member are from Visual Studio Code Codicons,\n"
        "https://github.com/microsoft/vscode-codicons\n"
        "Copyright (c) Microsoft Corporation and other contributors\n"
        "Licensed under the Creative Commons Attribution 4.0 International Public License,\n"
        "https://creativecommons.org/licenses/by/4.0/legalcode, which also contains the disclaimer of warranties.\n"
        "The icons were modified: the path data was rewritten and the colors were changed."])
    add("Material Icons (Apache-2.0), icons of the web interface, https://github.com/google/material-design-icons", [read(f"{REF}/LICENSE")])
    for name, package in npm_packages():
        add(f"{name} {package['version']} ({package.get('license', 'see below')}), npm", npm_license(package["resolved"], package["integrity"]))
    add(f"Rust {RUST} standard library (MIT OR Apache-2.0)", [fetch_text(f"{RUST_SOURCE}/{file}") for file in ("LICENSE-MIT", "LICENSE-APACHE")])
    add(f"Unicode tables of the Rust {RUST} standard library (Unicode-3.0)", [fetch_text(f"{RUST_SOURCE}/LICENSES/Unicode-3.0.txt")])
    add(f"compiler_builtins of Rust {RUST}", [fetch_text(f"{RUST_SOURCE}/library/compiler-builtins/{part}LICENSE.txt") for part in ("", "libm/")])
    for name, texts in std_licenses():
        add(name, texts)
    for p in linked_crates():
        root = os.path.dirname(p["manifest_path"])
        texts = [read(f) for f in license_files(root)]
        if p["name"] in ("ring", "rustls-webpki"):
            texts.append(isc_notices(root))
        add(f"{p['name']} {p['version']} ({p['license']}), crate", texts)

    if missing:
        sys.exit("no license text found in: " + ", ".join(missing))
    print("Licenses of the works which esmetrics is translated from, embeds or links, see NOTICE.")
    print("Generated by tools/third_party_licenses.py.")
    print("\nWhere a work is offered under a choice of licenses, it is used under the permissive one: zstd under the BSD license, not the GPLv2,")
    print('and works under "MIT OR Apache-2.0" under the Apache License 2.0.')
    for text, users in used_by.items():
        print("\n" + "=" * 100 + "\n" + "\n".join(users) + "\n" + "-" * 100 + "\n" + text)


main()
