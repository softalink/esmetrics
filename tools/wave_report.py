#!/usr/bin/env python3
"""Print reviews and open issues of a finished workflow and append API notes to docs/API.md.
Usage: wave_report.py <task output file> <crate names, comma separated, in item order>"""
import json, os, sys

data = json.load(open(sys.argv[1]))
items = data.get("result", data) if isinstance(data, dict) else data
items = json.loads(items) if isinstance(items, str) else items
api = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../docs/API.md"), "a")
for name, x in zip(sys.argv[2].split(","), items):
    if not x:
        print("=====", name, "NO RESULT")
        continue
    impl, review, fix = x["impl"], x.get("review") or {}, x.get("fix")
    api.write(f"\n## {name}\n{impl['apiNotes']}\n" + (f"\nAfter review:\n{fix['apiNotes']}\n" if fix else ""))
    print("=====", name, "branch", impl["branch"], "| review gates", review.get("gatesPass"), "| fixed", bool(fix))
    for i in review.get("issues", []):
        print("  review", i["severity"], i["file"][:70], "-", i["problem"][:330])
    print("  SUMMARY:", (fix or impl)["summary"][:2500])
    for i in (fix or impl)["openIssues"]:
        print("  open:", i[:420])
    for e in impl["exclusions"] + (fix or {}).get("exclusions", []):
        print("  EXCL", e)
