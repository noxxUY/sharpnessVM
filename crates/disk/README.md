# `disk` crate

`sharpnessvm-disk` creates raw GPT images with a FAT32 EFI System Partition. `alpine-image` downloads Alpine's x86_64 virt ISO, verifies its SHA-256 against `latest-releases.yaml` (or the versioned `.sha256` sidecar), and caches it in `guest/alpine/<version>/`.

The ISO reader supports ISO9660 and Joliet directory names. The image includes the ISO's kernel, initramfs, modloop, full `apks/` repository, and `.alpine-release` when present. `--netboot` retains the smaller netboot archive path, which does not include the offline package repository.

The default Alpine ISO cmdline is `console=ttyS0,115200 modules=loop,squashfs,sd-mod,usb-storage,virtio_pci,virtio_blk quiet alpine_dev=vda1:vfat modloop=/alpine/modloop-virt`. It follows the ISO's `boot/grub/grub.cfg` module list and `quiet` setting, and adds virtio storage modules, the ESP boot-media location, and SharpnessVM's serial console. Alpine's initramfs finds the offline APK repository on the ESP and starts OpenRC with a root `login:` prompt.

```powershell
cargo run -p disk -- alpine-image --out vms/alpine.img
cargo run -p disk -- alpine-image --out vms/alpine-netboot.img --netboot
cargo run -p disk -- ls vms/alpine.img '\alpine'
```
