#!/usr/bin/env python3
"""Compare benchmark results: compare.py go-1,go-2,go-3 rust-1,rust-2,rust-3 (medians; [min..max])."""
import json, os, statistics as st, sys

WORK = os.path.expanduser("~/esmetrics-ref/work")


def rows(r):
    out = {"CPU load, s": r["load_cpu_s"], "CPU queries, s": r["query_cpu_s"],
           "Peak RSS, MB": r["peak_mem"]["vm_hwm_mb"], "Peak anon RSS, MB": r["peak_mem"]["peak_anon_mb"],
           "Avg RSS, MB": r["peak_mem"]["avg_rss_mb"]}
    for k, label in (("storage_settled", "settled"), ("storage_merged", "merged")):
        if k in r:
            total = r[k]["total"]["bytes"]
            cache = r[k].get("dir:cache", {"bytes": 0})["bytes"]
            out[f"Storage {label}, MB"] = total / 1e6
            out[f"Storage {label} w/o cache, MB"] = (total - cache) / 1e6
    out["Ingest, M samples/s (higher is better)"] = r["ingest_rate"] / 1e6
    out |= {f"{q}, mean ms": v["mean_ms"] for q, v in r["queries"].items()}
    return out


sides = [[rows(json.load(open(f"{WORK}/result-{n}.json"))) for n in names.split(",")] for names in sys.argv[1:3]]
for key in sides[0][0]:
    go, rust = ([r[key] for r in s if key in r] for s in sides)
    g, r = st.median(go), st.median(rust)
    better = r > g if "higher" in key else r < g
    span = lambda v: f"[{min(v):.4g}..{max(v):.4g}]" if len(v) > 1 else ""
    print(f"{key:42} {g:10.4g} {span(go):20} {r:10.4g} {span(rust):20} {r / g:6.2f}x  {'ok' if better else 'WORSE'}")
