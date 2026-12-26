#!/usr/bin/env python3
"""Measure how much acknowledged data a kill -9 loses: crash_loss.py <trials> <name>=<binary>...
Writes one sample per series every 50 ms, kills the server at a random time, restarts it and reports the age of the
oldest lost sample at the moment of the kill, plus holes (lost samples older than surviving ones). Both servers get the same kill times."""
import json, os, random, signal, statistics as st, subprocess, sys, tempfile, time, urllib.request

PORT, SERIES = 18477, 50
BASE = f"http://127.0.0.1:{PORT}"


def start(binary, data):
    p = subprocess.Popen([binary, f"-storageDataPath={data}", f"-httpListenAddr=127.0.0.1:{PORT}", "-retentionPeriod=100y"],
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(200):
        try:
            urllib.request.urlopen(BASE + "/health", timeout=1).read()
            return p
        except OSError:
            time.sleep(0.05)
    raise SystemExit("server did not start")


def trial(binary, run_for, seed):
    base_ts = 1767225600000 + seed * 3_600_000
    with tempfile.TemporaryDirectory(dir=os.path.expanduser("~/esmetrics-ref/work")) as data:
        p = start(binary, data)
        t0, acked = time.time(), []
        while time.time() - t0 < run_for:
            n = len(acked)
            body = "".join(f"crash,s={i} v={n} {(base_ts + n) * 1_000_000}\n" for i in range(SERIES)).encode()
            assert urllib.request.urlopen(BASE + "/write", data=body).status == 204
            acked.append(time.time())
            time.sleep(0.05)
        killed = time.time()
        p.send_signal(signal.SIGKILL)
        p.wait()
        p = start(binary, data)
        got = [json.loads(l)["values"] for l in urllib.request.urlopen(BASE + "/api/v1/export?match[]=crash_v")]
        p.send_signal(signal.SIGKILL)
        p.wait()
    # The age of the oldest lost sample is the real loss window: newer samples may survive an older one.
    have = [set(map(int, v)) for v in got] or [set()]
    first_lost = min(next((n for n in range(len(acked)) if n not in h), len(acked)) for h in have)
    holes = [n for h in have[:1] for n in range(max(h, default=0)) if n not in h]
    loss = killed - (acked[first_lost] if first_lost < len(acked) else killed)
    if holes:
        print(f"  holes: {len(holes)} of {len(acked)} samples per series, ages "
              f"{killed - acked[holes[-1]]:.1f}..{killed - acked[holes[0]]:.1f} s, newest survivor {killed - acked[max(have[0])]:.1f} s")
    return loss, len(holes) > 0, len(got) not in (0, SERIES)


sides = dict(a.split("=", 1) for a in sys.argv[2:])
res = {k: [] for k in sides}
for i in range(int(sys.argv[1])):
    run_for = random.Random(i).uniform(6, 22)
    for name, binary in sides.items():
        res[name].append(trial(os.path.expanduser(binary), run_for, i))
for name, r in res.items():
    loss = [x[0] for x in r]
    print(f"{name:5} lost seconds: median {st.median(loss):.2f}  mean {st.mean(loss):.2f}  max {max(loss):.2f}  "
          f"| trials with holes: {sum(x[1] for x in r)} | partial series sets: {sum(x[2] for x in r)} | n={len(r)}")
