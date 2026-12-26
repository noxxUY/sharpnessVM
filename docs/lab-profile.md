# Hardware profile for malware analysis

Malware often stays quiet when it notices a VM, and then the analysis shows nothing. With this profile an analysis VM describes itself as a
common PC, the way sandboxes such as CAPE do. **It lowers the odds of being noticed; it does not hide the VM.** A sample that wants to know
can still tell (see "What still gives it away").

## Scope

Only for the analysis lab. It is not meant for anti-cheat, exam proctoring, DRM or licence checks, and it is not an option of ordinary VMs:

- It is not in `vm.toml`, the app or the CLI, nor a field of `MachineConfig`. The code that runs the lab has to call
  `vmm::Machine::with_profile(hv, config, Profile::Lab(identity))`. `Machine::new` is always `Profile::Standard`.
- The machine **refuses to start** with a network that reaches the internet, before it creates the partition.
  Only a VM without a network card, or with `UserNetConfig::simulated`, is accepted.
- It also refuses virtio disks and virtio-gpu, which exist only in VMs. It warns in the log about few processors, little memory, a small
  disk or a small screen.

With `Profile::Standard` everything is as before: tests compare the ACPI and SMBIOS tables byte for byte, and the fw_cfg files and PCI ids one by one.

## How it works

`lab::identity(seed)` invents a PC: maker, model, serial numbers, UUID, firmware. The same seed gives the same PC, so an analysis can be
repeated; use another seed for each lab VM. No maker or serial number is real. The names are in this public code, so they could be looked for
as well: `Identity` has public fields, and a lab that needs others can fill in its own.

The VMM hands it to the firmware as the fw_cfg file `opt/sharpnessvm/identity` (`fwcore::identity`), and the firmware writes the tables:

- **SMBIOS** (`fwcore::smbios_pc`): the processor as CPUID describes it, caches, two memory modules, connectors, slots, fans, voltages and
  temperatures. The sensors are only descriptions: their readings are fixed.
- **ACPI** (`crates/acpi`): the ids of the invented maker, a thermal zone (always 41 °C) and an empty WSMT.
- **UEFI**: the firmware vendor in the system table.
- **fw_cfg and the debug exit port** stop answering at `ExitBootServices`, until the next reset. In an ordinary VM they stay.

The VMM also changes the PCI ids of the display and the USB controller, the subsystem ids of every card (`lab::Relabeled`) and the serial numbers of the disks,
and turns the Hyper-V enlightenments off. No CPUID override is needed: a WHP partition without synthetic features has the hypervisor bit
clear and zeros from leaf `0x40000000` on, which is what an AMD processor answers.

## What common checks see

The checks are those of [al-khaser](https://github.com/LordNoteworthy/al-khaser) and [pafish](https://github.com/a0rtega/pafish), read as
reference and never run. "Measured" was read inside an Alpine Linux guest by a small checker of ours, on an AMD Ryzen 5 7600; "code" comes from
reading the code or from unit tests.

| Check | Ordinary VM | Lab profile | Still noticeable | Source |
|---|---|---|---|---|
| CPUID hypervisor bit | 1 | 0 | no | measured |
| CPUID leaf `0x40000000` | `Microsoft Hv` | zeros | not on AMD; an Intel processor does not answer zeros | measured |
| Processor name | the host's | the host's | no | measured |
| SMBIOS strings | SharpnessVM | invented PC | only if the invented names are known | measured |
| SMBIOS "virtual machine" bit, chassis | 1, other | 0, desktop | no | measured |
| Number of SMBIOS structures | 10 | 47 | no | measured |
| ACPI ids | `SHARPV`, `SHARPVM1` | invented PC | no | measured |
| ACPI thermal zone, WSMT | none | present | the temperature never changes | unit test |
| fw_cfg port `0x510` ("QEMU") | answers | `FF` | no | measured |
| PCI ids of display and USB | `1234:1111`, `1B36:000D` | `10DE:1C82`, `1B21:1242` | the display has no working NVIDIA driver, and its registers are not NVIDIA's | measured |
| PCI subsystem ids | `1AF4:1100` | those of each card | **the host bridge** | measured |
| PCI host bridge | `1B36:0008` | the same | **yes** | measured |
| Disk and DVD serial | `sharpnessvm-disk0` | invented | no | unit test |
| Disk and DVD model | `SharpnessVM Disk` | the same | **yes** | code |
| USB tablet | `SharpnessVM Tablet`, `1209:0001` | the same | **yes** | code |
| Monitor (EDID) | `SHV`, `SharpnessVM` | the same | **yes** | code |
| Sound codec | `1AF4:0010` | the same | **yes** | code |
| Network card MAC, addresses | local MAC, 10.0.2.x | Intel MAC, 192.168.1.x | no | unit test |
| Processors, memory, disk, screen | those of the configuration | the same, with a warning if they are small | if small | unit test |
| `RDTSC` around `CPUID` | about 2,100 cycles | about 2,100 cycles | **yes**, always | measured |
| Uptime, mouse, recent files, user and file names | the guest's | the same | depends on how the guest is prepared | not covered |

The rows that say "the same" with a bold "yes" are identities fixed in `crates/devices` and `crates/sound`. They need a parameter there.

## Timing

The processor always leaves the guest to run `CPUID`, and the hypervisor answers it. That trip costs about 2,100 cycles here, against one or two hundred in
a PC, and the usual limit of these checks is 1,000. WHP can also stop the guest at each `RDTSC`, so the VMM could subtract the trip, but this
is deliberately not done: each `RDTSC` would cost about 20,000 cycles, and the time would disagree with the ACPI timer and between
processors, which is easier to notice and breaks Windows' clock. **There is no fix for this check.**

## Windows

**Windows does not start with this profile yet, as far as it was tested.** Without the enlightenments, the Windows 11 23H2 installer stopped
at the logo with one processor busy, polling the ACPI timer. The clock chip had no periodic interrupt then; `vmm::rtc` adds it to analysis
machines, and whether that is enough is still to be checked.
