"""SharpnessVM benchmark driver.

    python run_bench.py host|sharp|vbox --out bench/results/<date> [--only boot,cpu,mem,disk,net,build] [--quick]

Every product runs the same commands (see bench/README.md). Raw outputs go to <out>/<product>/raw/*.txt and parsed
numbers to <out>/<product>/results.json. Guests are driven over their serial console (consoles.py).
"""
import argparse, json, os, re, statistics, subprocess, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from consoles import SharpnessConsole, VBoxConsole

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
WORK = r"C:\Users\noxx\Desktop\bench-work"
SHARP_EXE = os.path.join(ROOT, "target", "release", "sharpnessvm.exe")
PRIMEBENCH_WIN = os.path.join(ROOT, "bench", "primebench", "target", "release", "primebench.exe")
FIO_WIN = os.path.join(WORK, "fio-win", "fio", "fio.exe")
MASTER = os.path.join(WORK, "master.img")
DATA_SHARP = os.path.join(WORK, "data-sharp.img")
ISO_URL = "http://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/alpine-standard-3.25.1-x86_64.iso"
LUA_URL = "http://www.lua.org/ftp/lua-5.4.7.tar.gz"
REPOS = "http://dl-cdn.alpinelinux.org/alpine/v3.25/main\\nhttp://dl-cdn.alpinelinux.org/alpine/v3.25/community\\n"

# (name, rw, bs, iodepth, numjobs, seconds)
FIO_JOBS = [
    ("seq-write-1M-qd8", "write", "1M", 8, 1, 10),
    ("seq-read-1M-qd8", "read", "1M", 8, 1, 10),
    ("rand-read-4k-qd1", "randread", "4k", 1, 1, 15),
    ("rand-write-4k-qd1", "randwrite", "4k", 1, 1, 15),
    ("rand-read-4k-qd32", "randread", "4k", 32, 1, 15),
    ("rand-write-4k-qd32", "randwrite", "4k", 32, 1, 15),
    ("rand-read-4k-4jobs-qd32", "randread", "4k", 32, 4, 15),
]
RUNS = 3
NET_RUNS = 5  # internet throughput is the noisiest number: more samples


class Out:
    def __init__(self, base, product):
        self.dir = os.path.join(base, product)
        self.raw = os.path.join(self.dir, "raw")
        os.makedirs(self.raw, exist_ok=True)
        self.path = os.path.join(self.dir, "results.json")
        self.data = json.load(open(self.path)) if os.path.exists(self.path) else {}

    def save(self, key, value):
        self.data[key] = value
        json.dump(self.data, open(self.path, "w"), indent=1)

    def rawfile(self, name, text):
        with open(os.path.join(self.raw, name), "w", encoding="utf-8", newline="\n") as f:
            f.write(text)


def log(*a):
    print(time.strftime("%H:%M:%S"), *a, flush=True)


def med(xs):
    return statistics.median(xs)


# --------------------------------------------------------------------------- parsing
def parse_sysbench_cpu(t):
    return {"events_per_s": float(re.search(r"events per second:\s+([\d.]+)", t).group(1)),
            "lat_avg_ms": float(re.search(r"avg:\s+([\d.]+)", t).group(1)),
            "lat_p95_ms": float(re.search(r"95th percentile:\s+([\d.]+)", t).group(1)),
            "total_events": int(re.search(r"total number of events:\s+(\d+)", t).group(1))}


def parse_sysbench_mem(t):
    return {"mib_s": float(re.search(r"\(([\d.]+) MiB/sec\)", t).group(1))}


def parse_primebench(t):
    d = {}
    for k, v in re.findall(r"(\w+)=([\d.]+)", t):
        d[k] = float(v)
    return d


def parse_fio_json(txt):
    j = json.loads(txt)
    job = j["jobs"][0]
    out = {}
    for d in ("read", "write"):
        x = job[d]
        if x["io_bytes"] > 0:
            p99 = x["clat_ns"].get("percentile", {}).get("99.000000")
            out[d] = {"iops": x["iops"], "bw_mib_s": x["bw_bytes"] / 1048576.0,
                      "lat_mean_us": x["lat_ns"]["mean"] / 1000.0,
                      "lat_p99_us": (p99 / 1000.0) if p99 else None}
    return out


# --------------------------------------------------------------------------- guest sessions
def boot_times(make_console, n_warm, n, out, quick):
    times, discarded, i = [], 0, 0
    while len(times) < n:
        c = make_console()
        try:
            c.expect(r"login: ", 180)
            t = c.login_time - c.t0
            kicked = bool(c.kicks)
        finally:
            c.close()
        if kicked:  # the VirtualBox guest froze during this boot (see consoles.py): not a valid sample
            discarded += 1
            log(f"boot {i}: DISCARDED, guest froze and the watchdog had to unfreeze it ({t:.1f}s)")
        else:
            log(f"boot {i} ({'warm-up' if i < n_warm else 'measured'}): {t:.3f}s")
            if i >= n_warm:
                times.append(t)
            i += 1
        time.sleep(2)
    out.save("boot_s", {"runs": times, "median": med(times), "min": min(times), "max": max(times),
                        "discarded_frozen_boots": discarded})
    return times


def guest_setup(c, out, dev):
    info = {}
    log("guest: network + packages")
    c.run("ip link set eth0 up; udhcpc -i eth0 -q -n 2>&1 | tail -1", 30)
    c.run(f"printf '{REPOS}' > /etc/apk/repositories", 10)
    t0 = time.perf_counter()
    r = c.run("apk add fio sysbench jq 2>&1 | tail -3", 180)
    info["apk_add_s"] = time.perf_counter() - t0
    out.rawfile("00-setup.txt", r)
    c.run("cp $(ls /media/*/tools/primebench | head -1) /tmp/pb && chmod +x /tmp/pb", 20, check=True)
    meta = c.run("uname -a; cat /proc/cmdline; fio --version; sysbench --version; cat /etc/alpine-release; "
                 "nproc; grep MemTotal /proc/meminfo; grep -m1 'model name' /proc/cpuinfo; "
                 "grep -m1 flags /proc/cpuinfo | tr ' ' '\\n' | grep -c avx512; "
                 "cat /sys/devices/system/clocksource/clocksource0/current_clocksource; "
                 f"cat /sys/block/{dev}/queue/scheduler /sys/block/{dev}/queue/rotational /sys/block/{dev}/queue/nr_requests; "
                 f"cat /sys/block/{dev}/size; dmesg | grep -i hypervisor | head -2", 20)
    out.rawfile("01-guest-info.txt", meta)
    info["guest_info"] = meta
    out.save("setup", info)


def run_cpu(c, out, quick):
    t = 10 if quick else 30
    res = {}
    for threads in (1, 4):
        c.run(f"sysbench cpu --cpu-max-prime=20000 --threads={threads} --time=10 run >/dev/null", 60)  # warm-up
        runs = []
        for i in range(RUNS):
            o = c.run(f"sysbench cpu --cpu-max-prime=20000 --threads={threads} --time={t} run", t + 60)
            out.rawfile(f"cpu-sysbench-t{threads}-run{i}.txt", o)
            runs.append(parse_sysbench_cpu(o))
            log(f"sysbench cpu t{threads} run{i}: {runs[-1]['events_per_s']:.1f} ev/s")
        res[f"sysbench_t{threads}"] = runs
        c.run(f"/tmp/pb cpu --threads {threads} --time 5 >/dev/null", 30)
        runs = []
        for i in range(RUNS):
            o = c.run(f"/tmp/pb cpu --threads {threads} --time 10", 40)
            out.rawfile(f"cpu-primebench-t{threads}-run{i}.txt", o)
            runs.append(parse_primebench(o))
            log(f"primebench cpu t{threads} run{i}: {runs[-1]['events_per_s']:.1f} ev/s")
        res[f"primebench_t{threads}"] = runs
    out.save("cpu", res)


def run_mem(c, out, quick):
    res = {}
    for threads in (1, 4):
        for oper in ("write", "read"):
            cmd = f"sysbench memory --memory-block-size=1M --memory-total-size=1000T --memory-oper={oper} --threads={threads} --time=8 run"
            c.run(cmd.replace("--time=8", "--time=3") + " >/dev/null", 30)
            runs = []
            for i in range(RUNS):
                o = c.run(cmd, 60)
                out.rawfile(f"mem-sysbench-{oper}-t{threads}-run{i}.txt", o)
                runs.append(parse_sysbench_mem(o))
            res[f"sysbench_{oper}_t{threads}"] = runs
            log(f"sysbench mem {oper} t{threads}: {[r['mib_s'] for r in runs]}")
        c.run(f"/tmp/pb mem --threads {threads} --time 3 >/dev/null", 60)
        runs = []
        for i in range(RUNS):
            o = c.run(f"/tmp/pb mem --threads {threads} --time 5", 60)
            out.rawfile(f"mem-primebench-t{threads}-run{i}.txt", o)
            runs.append(parse_primebench(o))
        res[f"primebench_t{threads}"] = runs
        log(f"primebench mem t{threads}: {[(r['write_mib_s'], r['read_mib_s']) for r in runs]}")
    out.save("mem", res)


def fio_cmd_guest(dev, rw, bs, qd, nj, secs):
    return (f"fio --name=j --filename=/dev/{dev} --direct=1 --ioengine=libaio --rw={rw} --bs={bs} --iodepth={qd} "
            f"--numjobs={nj} --size=1G --runtime={secs} --time_based=1 --group_reporting "
            f"--eta=never --output-format=json --output=/tmp/fio.json && jq -M -c . /tmp/fio.json")


def run_disk(c, out, dev, quick):
    res = {}
    # fill the 1 GiB test region once so every product reads real (allocated) blocks
    c.run(f"fio --name=fill --filename=/dev/{dev} --direct=1 --ioengine=libaio --rw=write --bs=1M --iodepth=8 --size=1G --eta=never >/dev/null", 300)
    for name, rw, bs, qd, nj, secs in FIO_JOBS:
        secs = 5 if quick else secs
        cmd = fio_cmd_guest(dev, rw, bs, qd, nj, secs)
        c.run(cmd, secs + 120)  # warm-up (discarded)
        runs = []
        for i in range(RUNS):
            o = c.run(cmd, secs + 120)
            out.rawfile(f"disk-{name}-run{i}.json", o)
            line = [l for l in o.splitlines() if l.startswith("{")][-1]
            runs.append(parse_fio_json(line))
        res[name] = runs
        d = "read" if "read" in rw else "write"
        log(f"fio {name}: iops {[round(r[d]['iops']) for r in runs]} MiB/s {[round(r[d]['bw_mib_s']) for r in runs]}")
    out.save("disk", res)


def run_net(c, out, quick):
    res = {"download_s": [], "size_bytes": None}
    c.run("apk add curl >/dev/null 2>&1", 60)
    for i in range(NET_RUNS + 1):
        o = c.run(f"time wget -q -O /dev/null {ISO_URL}", 300)
        out.rawfile(f"net-download-run{i}.txt", o)
        m = re.search(r"real\s+(\d+)m\s+([\d.]+)s", o)
        secs = int(m.group(1)) * 60 + float(m.group(2))
        log(f"download run{i}: {secs:.2f}s ({'warm-up' if i == 0 else 'measured'})")
        if i > 0:
            res["download_s"].append(secs)
    o = c.run("ping -c 30 -i 0.2 1.1.1.1 | tail -3; ping -c 30 -i 0.2 10.0.2.2 | tail -3", 120)
    out.rawfile("net-ping.txt", o)
    res["ping_raw"] = o
    out.save("net", res)


def run_build(c, out, quick):
    c.run("apk add build-base >/dev/null 2>&1", 300)
    c.run(f"cd /tmp && wget -q {LUA_URL} && tar xzf lua-5.4.7.tar.gz", 120, check=True)
    runs = []
    for i in range(RUNS + 1):
        o = c.run("cd /tmp/lua-5.4.7 && time sh -c 'for i in 1 2 3 4 5; do make clean >/dev/null 2>&1; make -j4 linux >/dev/null 2>&1; done'", 300)
        out.rawfile(f"build-lua-run{i}.txt", o)
        m = re.search(r"real\s+(\d+)m\s+([\d.]+)s", o)
        secs = int(m.group(1)) * 60 + float(m.group(2))
        log(f"build lua run{i}: {secs:.2f}s")
        if i > 0:
            runs.append(secs)
    out.save("build", {"lua_make_j4_x5_s": runs})


def guest_session(make_console, out, dev, only, quick):
    c = make_console()
    try:
        c.login(180)
        guest_setup(c, out, dev)
        if "cpu" in only: run_cpu(c, out, quick)
        if "mem" in only: run_mem(c, out, quick)
        if "disk" in only: run_disk(c, out, dev, quick)
        if "net" in only: run_net(c, out, quick)
        if "build" in only: run_build(c, out, quick)
        out.rawfile(f"console-transcript-{'-'.join(sorted(only))}.txt", c.text())
        # sections may run in separate sessions (--only cpu, then --only mem, ...): keep a count per session
        kicks = out.data.get("watchdog_kicks_by_session", {})
        kicks[",".join(sorted(only))] = len(getattr(c, "kicks", []))
        out.save("watchdog_kicks_by_session", kicks)
        out.save("watchdog_kicks", sum(kicks.values()))
        stalls = out.data.get("stalls_by_session", {})
        stalls[",".join(sorted(only))] = len(getattr(c, "stalls", []))
        out.save("stalls_by_session", stalls)
    except Exception:
        out.rawfile(f"console-transcript-error-{'-'.join(sorted(only))}-{int(time.time())}.txt", c.text())
        raise
    finally:
        c.close()


# --------------------------------------------------------------------------- host
def sh(cmd, timeout=600):
    r = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    return r.stdout + r.stderr


def run_host(out, only, quick):
    t = 10 if quick else 30
    if "cpu" in only:
        res = {}
        for threads in (1, 4, 12):
            sh([PRIMEBENCH_WIN, "cpu", "--threads", str(threads), "--time", "5"])
            runs = []
            for i in range(RUNS):
                o = sh([PRIMEBENCH_WIN, "cpu", "--threads", str(threads), "--time", "10"])
                out.rawfile(f"cpu-primebench-t{threads}-run{i}.txt", o)
                runs.append(parse_primebench(o))
            res[f"primebench_t{threads}"] = runs
            log(f"host primebench cpu t{threads}: {[r['events_per_s'] for r in runs]}")
        out.save("cpu", res)
    if "mem" in only:
        res = {}
        for threads in (1, 4):
            sh([PRIMEBENCH_WIN, "mem", "--threads", str(threads), "--time", "3"])
            runs = []
            for i in range(RUNS):
                o = sh([PRIMEBENCH_WIN, "mem", "--threads", str(threads), "--time", "5"])
                out.rawfile(f"mem-primebench-t{threads}-run{i}.txt", o)
                runs.append(parse_primebench(o))
            res[f"primebench_t{threads}"] = runs
            log(f"host primebench mem t{threads}: {[(r['write_mib_s'], r['read_mib_s']) for r in runs]}")
        out.save("mem", res)
    if "disk" in only:
        fpath = os.path.join(WORK, "hostfio.dat")
        fio_name = fpath.replace("\\", "\\\\").replace(":", "\\:")
        res = {}
        for mode, direct in (("direct", 1), ("cached", 0)):
            def fio(rw, bs, qd, nj, secs, extra=()):
                args = [FIO_WIN, "--name=j", f"--filename={fio_name}", f"--direct={direct}", "--ioengine=windowsaio",
                        f"--rw={rw}", f"--bs={bs}", f"--iodepth={qd}", f"--numjobs={nj}", "--size=1G",
                        f"--runtime={secs}", "--time_based=1", "--group_reporting", "--thread",
                        "--output-format=json", *extra]
                return sh(args, secs + 300)
            fio("write", "1M", 8, 1, 3)  # fill / warm-up
            for name, rw, bs, qd, nj, secs in FIO_JOBS:
                secs = 5 if quick else secs
                fio(rw, bs, qd, nj, 3)  # warm-up
                runs = []
                for i in range(RUNS):
                    o = fio(rw, bs, qd, nj, secs)
                    out.rawfile(f"disk-{mode}-{name}-run{i}.json", o)
                    runs.append(parse_fio_json(o[o.index("{"):]))
                res[f"{mode}:{name}"] = runs
                d = "read" if "read" in rw else "write"
                log(f"host fio {mode} {name}: iops {[round(r[d]['iops']) for r in runs]}")
        try:
            os.remove(fpath)
        except OSError:
            pass
        out.save("disk", res)
    if "net" in only:
        res = {"download_s": []}
        for i in range(NET_RUNS + 1):
            o = sh(["curl.exe", "-s", "-o", "NUL", "-w", "%{time_total} %{size_download} %{speed_download}", ISO_URL])
            out.rawfile(f"net-download-run{i}.txt", o)
            log(f"host download run{i}: {o}")
            if i > 0:
                res["download_s"].append(float(o.split()[0]))
        res["size_bytes"] = int(float(o.split()[1]))
        o = sh(["ping", "-n", "30", "1.1.1.1"])
        out.rawfile("net-ping.txt", o)
        res["ping_raw"] = o
        out.save("net", res)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("product", choices=["host", "sharp", "vbox"])
    ap.add_argument("--out", required=True)
    ap.add_argument("--only", default="boot,cpu,mem,disk,net,build")
    ap.add_argument("--quick", action="store_true")
    a = ap.parse_args()
    only = set(a.only.split(","))
    name = {"host": "host", "sharp": "sharpnessvm", "vbox": "virtualbox"}[a.product]
    out = Out(os.path.abspath(a.out), name)
    if a.product == "host":
        run_host(out, only, a.quick)
        return
    if a.product == "sharp":
        mk = lambda: SharpnessConsole(SHARP_EXE, [MASTER, DATA_SHARP])
        dev = "vdb"
    else:
        mk = lambda: VBoxConsole("sharpbench", 4555)
        dev = "sdb"
    if "boot" in only:
        boot_times(mk, 1, 5, out, a.quick)
    rest = only - {"boot"}
    if rest:
        guest_session(mk, out, dev, rest, a.quick)


if __name__ == "__main__":
    main()
