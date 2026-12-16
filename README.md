# SharpnessVM

Virtualizador para Windows 11 escrito en Rust: VMM propio sobre Windows Hypervisor Platform (WHP), firmware UEFI propio, dispositivos virtio y GUI con GPUI. Ver `PLAN.md` y `docs/platform.md`.

## Requisitos

- Windows 11 con **Windows Hypervisor Platform** habilitado (`sharpnessvm check` lo verifica).
- Rust estable (MSVC) y el target `x86_64-unknown-none` para el firmware.
- Para la GUI en release: `fxc.exe` del Windows SDK (`GPUI_FXC_PATH` si no se encuentra).

## Uso rápido

```powershell
# 1. Firmware UEFI (una vez)
cd crates\firmware; cargo xtask; cd ..\..

# 2. Disco con Alpine Linux
cargo run --release -p disk --bin sharpnessvm-disk -- alpine-image --out vms\alpine.img

# 3. Arrancar (la consola serie queda en esta terminal; Ctrl+A y después X para detener)
cargo run --release -p sharpnessvm -- run --disk vms\alpine.img --mem 1G --cpus 4

# GUI
cargo run --release -p gui
```

Opciones útiles de `run`: `--boot-timeout <ms>` (menú de arranque), `--read-only`, `--doorbells`, `--no-enlightenments`, `--no-display` (sin placa de video; el PS/2 queda), `--debugcon <archivo>`. Con `SHARPNESSVM_STATS=1` se imprimen estadísticas de salidas de la vCPU al terminar.

## Estructura

| Crate | Qué hace |
|---|---|
| `crates/hv` | Abstracción de hypervisor + backend WHP (exits, decodificación MMIO, doorbells, enlightenments) |
| `crates/vmm` | Construye la máquina (memoria, buses, dispositivos) y corre las vCPU |
| `crates/devices` | UART 16550, PIT, CMOS, ACPI PM, IOAPIC, PCI, virtio-pci, virtio-blk, fw_cfg, pantalla Bochs/std-VGA (`bochs`, `display`), PS/2 i8042 |
| `crates/firmware` | Firmware UEFI `no_std` (vector de reset → modo largo → PCI/virtio → GPT/FAT → UEFI → Linux) |
| `crates/acpi` | Tablas ACPI (compartido con el firmware) |
| `crates/disk` | Imágenes raw sparse, GPT + ESP FAT32, descarga de Alpine (`sharpnessvm-disk`) |
| `crates/net` | virtio-net + NAT en modo usuario (smoltcp) |
| `crates/library` | Definiciones de VMs (`%USERPROFILE%\SharpnessVM\<vm>\vm.toml`) |
| `crates/gui` | Administrador de VMs con GPUI: pantalla (framebuffer + teclado PS/2) y consola serie |
| `crates/cli` | Binario `sharpnessvm` |
