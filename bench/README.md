# SharpnessVM benchmark: host vs SharpnessVM vs VirtualBox

Results of the run of 2026-12-16 and their explanation (in Spanish) are in [`RESULTS.md`](RESULTS.md); the raw outputs are in
[`results/2026-12-16/`](results/2026-12-16/). This file says how to repeat it.

## What is compared

| | Windows host | SharpnessVM | VirtualBox 7.2.24 |
|---|---|---|---|
| Hypervisor | – | WHP (own VMM) | WHP too ("NEM" mode, because Hyper-V is active on the host) |
| Firmware | – | own UEFI | VirtualBox EFI (EDK II) |
| Guest | – | Alpine 3.25.1 `virt`, kernel 7.3.9, diskless | the very same disk image |
| RAM / vCPU | 15 GB / 12 threads | 1 GiB / 4 | 1 GiB / 4 |
| Boot disk | – | raw image, virtio-blk | same image as fixed VDI, virtio-scsi |
| Data disk (2 GiB) | file on the same SSD | raw file, virtio-blk | fixed VDI, virtio-scsi |
| Host I/O cache | – | on (plain buffered file I/O) | on |
| Network | – | virtio-net, own NAT | virtio-net, VirtualBox NAT |
| Console | – | serial on stdio | serial (UART1) as a TCP server |

Exact VirtualBox settings: [`virtualbox-vm-settings.md`](virtualbox-vm-settings.md).

## Tools

- `scripts/consoles.py`: drives a guest over its serial console (SharpnessVM: stdio pipes; VirtualBox: TCP).
- `scripts/run_bench.py host|sharp|vbox --out bench/results/<date>`: runs everything and writes `results.json` + `raw/`.
- `scripts/summarize.py bench/results/<date>`: medians and ranges as markdown tables.
- `primebench/`: a tiny Rust program (`cpu` = count primes by trial division like `sysbench cpu`; `mem` = stream through a
  big buffer). The *same source* is built for Windows (`cargo build --release`) and for Linux
  (`cargo build --release --target x86_64-unknown-linux-musl`, links with the bundled `rust-lld`, no C compiler needed), so
  the host and both guests run an identical workload. `sysbench` 1.0.20 (Alpine package) is also run in the guests, but
  there is no Windows build of it, so the host can only be compared through `primebench`.
- `fio` 3.43: Alpine package in the guests; on Windows the official `fio-3.43-x64.msi` from github.com/axboe/fio (SHA-256
  checked against the digest GitHub publishes), unpacked with `msiexec /a` into an empty folder (no admin needed).
- `guest/bench.sh`, `guest/host-info.sh`: the older manual scripts (kept for running by hand in an installed guest).

## Repeat it

```powershell
cargo build --release
cd bench\primebench; cargo build --release; cargo build --release --target x86_64-unknown-linux-musl; cd ..\..
# 1. master image + tools inside the ESP, a 2 GiB data disk
copy vms\alpine-offline.img <work>\master.img
target\release\sharpnessvm-disk.exe put <work>\master.img bench\primebench\target\x86_64-unknown-linux-musl\release\primebench \tools\primebench
# 2. the VirtualBox VM (see virtualbox-vm-settings.md), then:
python bench\scripts\run_bench.py host  --out bench\results\<date>
python bench\scripts\run_bench.py sharp --out bench\results\<date>
python bench\scripts\run_bench.py vbox  --out bench\results\<date> --only boot
# VirtualBox: one guest session per section, so a session that dies only loses that section (just run it again)
foreach ($s in 'cpu','mem','disk','net','build') { python bench\scripts\run_bench.py vbox --out bench\results\<date> --only $s }
python bench\scripts\summarize.py bench\results\<date>
```

Never commit disk images (`*.img`, `*.vdi` are ignored).
