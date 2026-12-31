#!/usr/bin/env python3
"""Check that every program builds in release mode, starts, and prints the same -help as the official binary, except for the names in `renamed`.

  compare_help.py [--bin target/release] [--release <dir of the official programs>] [--no-build]

The release profile differs from the others: a panic aborts, and everything is optimized as a whole. Default values in
the texts depend on the machine, so both programs run here.
"""
import argparse, difflib, json, os, re, subprocess, sys

sys.dont_write_bytecode = True  # keeps the source tree clean
sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../bench"))
import osproc
from upstream import HOME, VERSION

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PROGRAMS = {
    "victoria-metrics": "victoria-metrics-prod",
    **{name: f"vmutils-linux-amd64-{VERSION}/{name}-prod"
       for name in ("vmagent", "vmalert", "vmalert-tool", "vmauth", "vmbackup", "vmctl",
                    "vmrestore")},
    **{name: f"victoria-metrics-linux-amd64-{VERSION}-cluster/{name}-prod" for name in ("vminsert", "vmselect", "vmstorage")},
}
# The subcommands with their own texts.
SUBCOMMANDS = {
    "vmalert-tool": [["unittest"]],
    "vmctl": [[c] for c in ("opentsdb", "influx", "remote-read", "prometheus", "mimir", "thanos", "vm-native", "verify-block")],
}

# The names which differ from upstream's in the texts of the programs. Nothing else may differ.
NAMES = osproc.PROGRAMS | {"vmsingle": "esmetrics", "VictoriaMetrics": "EsMetrics", "VMAlert": "EsmAlert"}
# What keeps its name: links, default values, state files, flags and HTTP paths, protocols, the enterprise version, and the services whose metrics
# -remoteWrite.mdx.enable selects.
KEPT = (r"https://\S+", r'\(default "[^"]*"\)', r"vmctl-vm-native-", r"-vmalert\.", r"/vmalert/", r"'vmalert/", r"VictoriaMetrics (?:remote write|[Nn]ative|[Ee]nterprise)",
        r"[Ee]nterprise version of \w+", r'"datasource":"VictoriaMetrics"', r"VictoriaMetrics (?:services|metrics|self-monitoring)")
RENAMED = re.compile(rf"({'|'.join(KEPT)})|\b({'|'.join(sorted(NAMES, key=len, reverse=True))})\b")


def renamed(text):
    """The text of an official program with the names of this repository."""
    return RENAMED.sub(lambda m: m[1] or NAMES[m[2]], text)


def run(binary, args, rename=str):
    p = subprocess.run([binary, *args], capture_output=True, text=True, timeout=60, stdin=subprocess.DEVNULL)
    # Of vmalert-tool and vmctl, whose help shows the version, and which log how long they ran.
    masked = re.sub(r"(esmalert-tool|esmctl)-\S+-tags-(v[0-9.]+)\S*", r"\1-\2", rename(p.stdout + p.stderr))
    masked = re.sub(r"[0-9/]+ [0-9:]+ Total time: .*", "Total time", masked)
    return [f"exit code {p.returncode}\n", *masked.splitlines(True)]


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--bin", default=os.path.join(ROOT, "target/release"))
    p.add_argument("--release", default=f"{HOME}/release")
    p.add_argument("--no-build", action="store_true")
    a = p.parse_args()
    if not a.no_build:
        subprocess.run(["cargo", "build", "--release", "--locked", "--workspace"], cwd=ROOT, check=True)
    ported = {t["name"] for t in bin_targets()}
    known = {osproc.PROGRAMS[name] for name in PROGRAMS}
    failed = ported != known
    if failed:
        print(f"the programs of the workspace and of this script differ: {sorted(ported ^ known)}")
    for name in sorted(n for n in PROGRAMS if osproc.PROGRAMS[n] in ported):
        for args in [[], *SUBCOMMANDS.get(name, [])]:
            args = [*args, "-help"]
            # The releases for Windows have no directories.
            official = osproc.binary(a.release, name) if osproc.WINDOWS else os.path.join(a.release, PROGRAMS[name])
            go, rust = run(official, args, renamed), run(osproc.binary(a.bin, name), args)
            is_equal = go == rust and len(go) > 5
            failed |= not is_equal
            print(f"{'equal' if is_equal else 'DIFFERS':8} {osproc.PROGRAMS[name]} {' '.join(args)} ({len(go)} lines)")
            sys.stdout.writelines([] if is_equal else difflib.unified_diff(go, rust, "go", "rust", n=0))
    return failed


def bin_targets():
    out = subprocess.run(["cargo", "metadata", "--locked", "--no-deps", "--format-version=1"], cwd=ROOT, check=True,
                         capture_output=True, text=True).stdout
    return [t for p in json.loads(out)["packages"] for t in p["targets"] if "bin" in t["kind"]]


if __name__ == "__main__":
    sys.exit(main())
