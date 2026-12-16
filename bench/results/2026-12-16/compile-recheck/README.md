# Compile re-check (16/12/2026, 18:52–19:27)

The main run had SharpnessVM compiling Lua in 12.6 s vs VirtualBox 9.1 s. But the two were not measured the same way:
VirtualBox ran every section in a freshly booted guest (`--only build`), SharpnessVM ran all sections in one long session
with the compile last.

Same method for both: `run_bench.py <p> --only build`, fresh guest each time, alternating SharpnessVM / VirtualBox, 3
rounds × 3 measured compiles (after the usual warm-up). Raw files: `round<N>-<product>/`.

| | Measured compiles (s) | Median |
|---|---|---|
| SharpnessVM | 8.81 8.69 9.28 9.34 8.96 8.80 9.20 9.01 8.99 | **8.99** |
| VirtualBox | 12.77 10.27 10.50 11.92 11.11 10.86 9.88 13.41 12.96 | 11.11 |

Exit counts during a compile (`SHARPNESSVM_STATS=1`, `scripts/stats_build.py`): ~550 exits/s on the busiest vCPU, mostly
the serial console; VM exits are not a cost here. The guest uses Hyper-V enlightenments (hv clocksource, `hv_send_ipi`,
enlightened APIC).

SharpnessVM in one long session (after the cpu+mem sections) compiles slower: 12.5–12.9 s in the main run, ~10.3 s after
`--only cpu,mem,build`; after `disk,build` or `net,build`, ~9 s. Ruled out: host CPU heat (8 minutes of 12-thread load
before a fresh session: 8.8–9.1 s) and guest transparent huge pages (`scripts/thp_build.py`: on and off both 9.2–12 s,
no pattern). The cause is still open. VirtualBox could not be measured in one long session (it froze), so whether it
slows down the same way is unknown.
