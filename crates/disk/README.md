# `disk` crate

`sharpnessvm-disk` creates raw GPT images with a FAT32 EFI System Partition and fetches Alpine's x86_64 virt netboot payload.

Alpine's `latest-releases.yaml` publishes a SHA-256 for the `alpine-netboot` archive. Fetching the latest stable version verifies that complete archive before extracting `vmlinuz-virt`, `initramfs-virt`, and `modloop-virt`. For an explicitly requested older version absent from that YAML, the tool reads and verifies the versioned archive's `.sha256` sidecar. Both checksums are fetched over HTTPS from the official Alpine mirror; they are integrity checks, not independent signature verification. Alpine publishes no checksum sidecars for the individual files inside the versioned netboot directory.

The Alpine image cmdline uses `console=ttyS0,115200 rdinit=/bin/sh` to open a shell directly from the initramfs without requiring guest networking or an APK repository. It also passes the virtio and storage module list used by Alpine's netboot setup. The modloop is stored on the ESP for later normal diskless boot configuration.

```powershell
cargo run -p disk -- fetch-alpine
cargo run -p disk -- alpine-image --out vms/alpine.img
cargo run -p disk -- ls vms/alpine.img '\alpine'
```
