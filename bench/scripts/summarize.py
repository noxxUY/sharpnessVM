"""Turn bench/results/<date>/{host,sharpnessvm,virtualbox}/results.json into medians + ranges (markdown tables).

    python summarize.py bench/results/2026-12-16 > summary.md
"""
import json, os, statistics, sys

base = sys.argv[1]
P = ["host", "sharpnessvm", "virtualbox"]
R = {p: json.load(open(os.path.join(base, p, "results.json"))) for p in P if os.path.exists(os.path.join(base, p, "results.json"))}


def stat(vals, fmt="{:.0f}"):
    if not vals:
        return "-"
    m = statistics.median(vals)
    return (fmt + " ({}–{})").format(m, fmt.format(min(vals)), fmt.format(max(vals))).replace("{}", "")


def cell(vals, fmt="{:.0f}"):
    if not vals:
        return "-"
    return f"{fmt.format(statistics.median(vals))} ({fmt.format(min(vals))}–{fmt.format(max(vals))})"


def row(title, getter, fmt="{:.0f}", products=P):
    cells = []
    for p in products:
        try:
            cells.append(cell(getter(R[p]), fmt))
        except (KeyError, TypeError, IndexError):
            cells.append("-")
    return f"| {title} | " + " | ".join(cells) + " |"


def head(title):
    return f"\n### {title}\n\n| Medida | Windows (host) | SharpnessVM | VirtualBox |\n|---|---|---|---|"


print(head("Arranque (segundos hasta el login)"))
print(row("Arranque en frío", lambda r: r["boot_s"]["runs"], "{:.2f}"))

print(head("CPU: eventos por segundo (más alto = mejor)"))
for t in (1, 4):
    print(row(f"primebench, {t} hilo(s)", lambda r, t=t: [x["events_per_s"] for x in r["cpu"][f"primebench_t{t}"]]))
for t in (1, 4):
    print(row(f"sysbench, {t} hilo(s)", lambda r, t=t: [x["events_per_s"] for x in r["cpu"][f"sysbench_t{t}"]]))
print(row("primebench, 12 hilos (host)", lambda r: [x["events_per_s"] for x in r["cpu"]["primebench_t12"]]))

print(head("Memoria: MiB/s (más alto = mejor)"))
for t in (1, 4):
    for k, lbl in (("write_mib_s", "escritura"), ("read_mib_s", "lectura")):
        print(row(f"primebench {lbl}, {t} hilo(s)", lambda r, t=t, k=k: [x[k] for x in r["mem"][f"primebench_t{t}"]]))
for t in (1, 4):
    for o, lbl in (("write", "escritura"), ("read", "lectura")):
        print(row(f"sysbench {lbl}, {t} hilo(s)", lambda r, t=t, o=o: [x["mib_s"] for x in r["mem"][f"sysbench_{o}_t{t}"]]))

jobs = ["seq-write-1M-qd8", "seq-read-1M-qd8", "rand-read-4k-qd1", "rand-write-4k-qd1", "rand-read-4k-qd32",
        "rand-write-4k-qd32", "rand-read-4k-4jobs-qd32"]
for mode in ("direct", "cached"):
    print(f"\n### Disco, fio. Host en modo `{mode}`\n\n| Prueba | Host ({mode}) IOPS | SharpnessVM IOPS | VirtualBox IOPS | Host MiB/s | SharpnessVM MiB/s | VirtualBox MiB/s |\n|---|---|---|---|---|---|---|")
    for j in jobs:
        d = "read" if "read" in j else "write"
        cells = []
        for key in ("iops", "bw_mib_s"):
            for p in P:
                try:
                    k = f"{mode}:{j}" if p == "host" else j
                    cells.append(cell([x[d][key] for x in R[p]["disk"][k]], "{:.0f}"))
                except (KeyError, TypeError):
                    cells.append("-")
        print(f"| {j} | " + " | ".join(cells) + " |")
print("\n### Latencia media de disco, de punta a punta (microsegundos, más bajo = mejor)\n\n| Prueba | Host direct | SharpnessVM | VirtualBox |\n|---|---|---|---|")
for j in ("rand-read-4k-qd1", "rand-write-4k-qd1"):
    d = "read" if "read" in j else "write"
    cells = []
    for p in P:
        try:
            k = f"direct:{j}" if p == "host" else j
            runs = R[p]["disk"][k]
            # only the mean: the saved p99 is of completion latency (clat), which misses the time SharpnessVM spends
            # inside the submit call (its virtio-blk completes requests synchronously during the notify exit)
            cells.append(cell([x[d]["lat_mean_us"] for x in runs], "{:.0f}"))
        except (KeyError, TypeError):
            cells.append("-")
    print(f"| {j} | " + " | ".join(cells) + " |")

print(head("Red"))
print(row("Descarga ISO (segundos)", lambda r: r["net"]["download_s"], "{:.2f}"))
print(head("Compilación"))
print(row("Lua 5.4.7, 5 compilaciones seguidas, make -j4 (segundos)", lambda r: r["build"]["lua_make_j4_x5_s"], "{:.1f}"))
