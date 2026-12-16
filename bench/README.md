# SharpnessVM benchmark protocol

This protocol compares the Windows host, SharpnessVM, and VirtualBox 7 using the same Alpine guest installation and benchmark tools. Keep the generated raw image and result files out of git.

## Prepare once

1. Use one Windows 11 host, plugged into power, with no other heavy workloads. Record the CPU model, logical processor count, RAM, Windows build, storage model, and free space.
2. Create an Alpine `virt` guest disk and install Alpine to its Linux partition. The initial `sharpnessvm-disk alpine-image` image opens an initramfs shell without networking; provision a normal Alpine installation and add `fio` and `sysbench` before measuring.
3. Shut the guest down cleanly and make one immutable master image. Use byte-identical copies for SharpnessVM and VirtualBox. Keep firmware mode, RAM, vCPU count, disk controller, and virtual disk size identical where each product allows it. For the host baseline, run the same tools and data size on the host filesystem that stores the guest images.
4. Record the exact Alpine release, kernel, `fio` and `sysbench` versions, image hash, VM settings, and filesystem/mount options with the results.

## Measure

- **Boot to shell:** cold boot five times per VM product. Start the wall clock immediately before the VM start command and stop on the first interactive serial shell prompt. Record each elapsed time and report median and range. Exclude the first boot after package installation and avoid measuring resume-from-saved-state.
- **CPU:** run `bench/guest/bench.sh` in the guest and run the same `sysbench cpu` command on the host. Use the same prime limit, duration, and thread count (first 1, then all logical guest CPUs). Record events per second and wall time.
- **Sequential disk:** run the guest script against a mounted guest data filesystem backed by the image. It performs 1 MiB direct sequential write then read. Run host `fio` with the same block size, direct-I/O setting, file size, and filesystem on the image-storage volume.
- **Random disk:** the guest script performs 4 KiB direct random write then read at queue depth 16. Run the same `fio` job on the host image-storage volume. Record IOPS, bandwidth, and average/99th percentile latency.
- Run disk workloads three times after one warm-up, with the same test file size and cache policy. Remove test files between products and keep host free space above the test file size.

For the Windows host CPU baseline, use `sysbench cpu --cpu-max-prime=20000 --threads=1 --time=60 run`, then repeat with `--threads` set to the guest vCPU count. For Windows `fio`, use the guest script's same workload options with `--ioengine=windowsaio` and a file on the VM image-storage volume; keep `--size`, `--rw`, `--bs`, `--direct`, and `--iodepth` identical.

Save raw command output alongside a CSV containing product, run number, settings, boot seconds, CPU events/sec, sequential read/write MiB/s, random read/write IOPS, and random latency. Do not compare results collected with different power plans, image contents, guest tools, or storage locations.

## Guest scripts

Run the scripts from an installed Alpine system with `fio` and `sysbench` available. Mount a dedicated, disposable data filesystem at `/mnt/bench`; the scripts refuse to use `/` or an unmounted directory. Set `FIO_SIZE` to the same test-file size for every product (default `1G`).

```sh
apk add fio sysbench
mkdir -p /mnt/bench
./bench/guest/host-info.sh
BENCH_DIR=/mnt/bench ./bench/guest/bench.sh | tee guest-results.txt
```

The current VMM and firmware do not yet provide an end-to-end boot run, so this protocol is ready for use once the guest can boot and the data partition is provisioned.
