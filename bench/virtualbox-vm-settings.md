# VirtualBox VM used in the benchmark ("sharpbench")

VirtualBox 7.2.24 r175303, Windows 11 host with Hyper-V active. VirtualBox therefore runs on top of the Windows Hypervisor
Platform (its "NEM" engine), the same layer SharpnessVM uses: `VBox.log` says `HM: HMR3Init: Attempting fall back to NEM:
AMD-V is not available` followed by `NEM:` lines, and `NEM: Destroying partition ... with its 4 VCpus` at power off.

```text
VBoxManage createvm --name sharpbench --ostype Linux26_64 --basefolder <work>\vbox --register
VBoxManage modifyvm sharpbench --memory 1024 --cpus 4 --firmware efi64 --chipset ich9 --ioapic on --x86-x2apic on \
    --paravirt-provider default --nested-paging on --large-pages on --x86-vtx-vpid on \
    --graphicscontroller none --audio-enabled off --usb-ehci off --usb-ohci off --usb-xhci off \
    --nic1 nat --nic-type1 virtio --uart1 0x3F8 4 --uart-mode1 tcpserver 4555 --uart-type1 16550A \
    --boot1 disk --boot2 none --boot3 none --boot4 none --firmware-boot-menu disabled \
    --firmware-logo-fade-in off --firmware-logo-fade-out off --firmware-logo-display-time 0 --rtc-use-utc on
VBoxManage storagectl sharpbench --name VirtIO --add virtio-scsi --controller VirtIO --hostiocache on --portcount 2
VBoxManage convertfromraw <work>\master.img <work>\boot.vdi --format VDI --variant Fixed   # same bytes as SharpnessVM's image
VBoxManage createmedium disk --filename <work>\data.vdi --size 2048 --format VDI --variant Fixed
VBoxManage storageattach sharpbench --storagectl VirtIO --port 0 --device 0 --type hdd --medium <work>\boot.vdi
VBoxManage storageattach sharpbench --storagectl VirtIO --port 1 --device 0 --type hdd --medium <work>\data.vdi
```

Effective values (`showvminfo --machinereadable`): `paravirtprovider=default` → `effparavirtprovider=kvm` (the guest reports
"Hypervisor detected: KVM", kvm-clock), `nestedpaging/largepages/vtxvpid/vtxux=on`, `hpet=off`, `graphicscontroller=null`,
storage controller `VirtioSCSI` (2 ports), NIC `virtio` on NAT, UART1 `0x3f8,4` in `tcpserver,4555` mode.
Host I/O cache: on (the same as SharpnessVM, which uses plain buffered file I/O).

## Booting the same image

VirtualBox's EFI does not read our `\sharpnessvm\boot.toml`. The image is *byte-identical* to SharpnessVM's (its fallback
`\EFI\BOOT\BOOTX64.EFI` is the Alpine kernel, an EFI-stub image), and the kernel command line is given to it as the
**optional data of the NVRAM boot entry `Boot0001`** (the UEFI way of passing load options, what `efibootmgr -u` does):

```text
VBoxManage modifynvram sharpbench changevar --name=Boot0001 --filename=<Boot0001 with the cmdline appended as UTF-16>
initrd=\alpine\initramfs-virt console=ttyS0,115200 modules=loop,squashfs,sd-mod,usb-storage,virtio_pci,virtio_scsi quiet alpine_dev=sda1:vfat modloop=/alpine/modloop-virt
```

This is SharpnessVM's command line with two changes forced by the hardware: `virtio_blk` → `virtio_scsi` and
`alpine_dev=vda1` → `sda1` (VirtualBox offers virtio-**scsi**, not virtio-blk), plus `initrd=` (the stub loads the initrd itself
because there is no boot loader). VirtualBox's EFI starts the kernel straight from the NVRAM entry: no EFI shell and no `startup.nsh` needed.

## Frozen guests (finding)

With VirtualBox on WHP the guest **froze completely** every few minutes of load (all vCPUs idle, 0 % host CPU, no timer
interrupt, no serial/network traffic; `VBoxManage controlvm pause` + `resume` brings it back immediately). It happened with
`paravirt-provider` kvm, hyperv and none, with `nohz=off`, and with and without a VMSVGA adapter. Our harness prints a heartbeat byte
from the guest every second and, when it stops for 5 s, pauses and resumes the VM; a measurement during which that happened is
thrown away and repeated. SharpnessVM never froze in any run. In the final VirtualBox run (one guest session per section) no freeze happened.

A second, related symptom: a guest thread blocked in `sleep`/`nanosleep` was sometimes **never woken** while all 4 vCPUs
were busy. The first primebench (main thread sleeps, then tells the workers to stop) hung every time with 4 threads;
primebench now lets each worker watch the clock itself, like sysbench, and host, SharpnessVM and VirtualBox were all
measured again with it. The harness also interrupts (Ctrl+C) and repeats a command that does not finish in time while the
guest is alive (`stalls_by_session` in `results.json`; once in the final run, on a plain `uname`). The number of interventions is saved in each `results.json`
(`watchdog_kicks`) and reported in `RESULTS.md`.

The VM is left registered for re-runs; delete it with `VBoxManage unregistervm sharpbench --delete` (this file keeps the settings).
