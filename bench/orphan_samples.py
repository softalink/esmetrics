#!/usr/bin/env python3
"""Look for samples which survive kill -9 without their index entries: orphan_samples.py <trials> <name>=<binary>...

Existing series get samples on new days, each of which needs new per-day index entries, until the server is killed at a
random time. An orphan is a sample which is on disk, but which queries limited to its day don't return, since the index
entry for the day is lost. All the binaries get the same samples and kill times. Exits with 1 if there are orphans.
"""
import http.client, json, os, random, signal, subprocess, sys, tempfile, time, urllib.parse

PORT = int(os.environ.get("PORT", 18478))
SERIES, DAYS, DAY, START = 2000, 28, 86400, 1793491200  # 2026-11-01
FIRST_DAY = 5


def request(method, path, body=None):
    c = http.client.HTTPConnection("127.0.0.1", PORT, timeout=60)
    c.request(method, path, body)
    r = c.getresponse()
    data = r.read()
    c.close()
    return r.status, data


def start(binary, data):
    p = subprocess.Popen([binary, f"-storageDataPath={data}", f"-httpListenAddr=127.0.0.1:{PORT}", "-retentionPeriod=100y"],
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    while True:
        try:
            if request("GET", "/health")[0] == 200:
                return p
        except OSError:
            if p.poll() is not None:
                raise SystemExit(f"{binary} exited with {p.returncode}")
            time.sleep(0.03)


def kill(p):
    p.send_signal(signal.SIGKILL)
    p.wait()


def export(first_day, days):
    """Returns the timestamps of the samples for every series."""
    begin = START + DAY * first_day
    args = urllib.parse.urlencode({"match[]": "orphan", "start": begin, "end": begin + DAY * days - 0.001})
    status, data = request("GET", "/api/v1/export?" + args)
    assert status == 200, data
    return {int(j["metric"]["s"]): set(j["timestamps"]) for j in map(json.loads, data.splitlines())}


def write(rows):
    body = "".join(f'orphan{{s="{s}"}} 1 {ts}\n' for s, ts in rows)
    status, data = request("POST", "/api/v1/import/prometheus", body)
    assert status == 204, data


def trial(binary, seed):
    """Returns the numbers of acknowledged samples, survivors, orphans and series missing in the first export."""
    run_for = random.Random(seed).uniform(6, 20)
    r = random.Random(seed)
    with tempfile.TemporaryDirectory(dir=os.path.expanduser("~/esmetrics-ref/work")) as data:
        p = start(binary, data)
        try:
            write([(s, (START + DAY * FIRST_DAY) * 1000 + s) for s in range(SERIES)])
            time.sleep(13)  # The series themselves must reach the disk.
            pairs = [(s, day) for s in range(SERIES) for day in range(DAYS) if day != FIRST_DAY]
            r.shuffle(pairs)
            acked, begin = [], time.time()
            while time.time() - begin < run_for:
                batch, pairs = pairs[:100], pairs[100:]
                rows = [(s, (START + DAY * day + r.randrange(DAY)) * 1000) for s, day in batch]
                write(rows)
                acked += rows
                time.sleep(0.04)
            kill(p)
            p = start(binary, data)
            first, full = export(0, DAYS), export(0, DAYS)
            by_day = [export(day, 1) for day in range(DAYS)]
        finally:
            kill(p)
    day_of = lambda ts: (ts // 1000 - START) // DAY
    survived = [(s, ts) for s, ts in acked if ts in full.get(s, ())]
    orphans = sum(ts not in by_day[day_of(ts)].get(s, ()) for s, ts in survived)
    return len(acked), len(survived), orphans, len(set(full) - set(first))


def main():
    binaries = dict(a.split("=", 1) for a in sys.argv[2:])
    totals = {name: [0, 0] for name in binaries}
    trials = int(sys.argv[1])
    for i in range(trials):
        for name, binary in binaries.items():
            acked, survived, orphans, hidden = trial(os.path.expanduser(binary), PORT + i)
            totals[name][0] += orphans > 0
            totals[name][1] += orphans
            print(f"{i} {name}: acked={acked} survived={survived} orphans={orphans} "
                  f"series missing in the first export={hidden}", flush=True)
    for name, (with_orphans, orphans) in totals.items():
        print(f"{name}: trials with orphans {with_orphans}/{trials}, orphans {orphans}")
    sys.exit(any(orphans for _, orphans in totals.values()))


if __name__ == "__main__":
    main()
