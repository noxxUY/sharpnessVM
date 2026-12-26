# SharpnessVM: plan de la semana

Virtualizador para Windows 11 escrito en Rust, al estilo de VirtualBox o VMware, con firmware UEFI propio. Plan acordado el 2026-12-15 en una sesión de preguntas y respuestas. Lo que sigue (VMs para agentes de IA, con MCP) está en `docs/plan-agentes.md`.

## Objetivo de la semana

Arrancar **Alpine Linux "virt" hasta una shell** con **nuestro firmware UEFI en Rust**, desde un **disco GPT/FAT** sobre **virtio-blk**, con **hasta 4 vCPU**, y medir el rendimiento contra el host y contra VirtualBox 7. Al principio se usa una CLI; desde el día 5 hay GUI con GPUI.

Prioridad: **rendimiento** en CPU, memoria y disco, lo más cerca posible del host.

## Decisiones

| Área | Decisión |
|---|---|
| Hypervisor | VMM propio sobre **Windows Hypervisor Platform (WHP)**. Interfaz `trait Hypervisor` para enchufar después un backend AMD-V/SVM propio |
| Firmware | **UEFI mínimo en Rust** (`no_std`, 64 bits). La vCPU arranca en el vector de reset real (`0xFFFFFFF0`); un stub en ensamblador pasa a modo largo |
| Menú de arranque | En texto: elegir entrada, con timeout. Setup completo → roadmap |
| Arranque | Disco GPT con ESP FAT. El firmware carga el **kernel Linux como aplicación EFI** (EFI stub), con initrd y cmdline |
| Medios | Solo imágenes de disco. ISOs (El Torito, GRUB EFI) → roadmap |
| Invitado | Kernel e initramfs de Alpine `virt` (descarga oficial) metidos en la imagen con `sharpnessvm disk create` |
| Dispositivos | UART 16550 (serie), bus PCI (puertos CF8/CFC + ECAM), virtio-blk (disco raw sparse), RTC/CMOS, IOAPIC, ACPI (RSDP/XSDT/MADT/FADT/DSDT). Local APIC acelerado por WHP |
| vCPU | Primero 1, varias (objetivo 4) desde el día 4. Un hilo del host por vCPU |
| Red | virtio-net + NAT en modo usuario con `smoltcp`: extra de los días 6-7; si no llega, → roadmap |
| Gráficos | Framebuffer simple en la ventana GPUI (días 6-7) detrás de `trait Display`. GPU acelerada (virtio-gpu) → roadmap |
| Interfaz | Primero CLI (`sharpnessvm`), GUI con **GPUI 0.3** + `gpui-component` desde el día 5. Consola serie sobre `alacritty_terminal` |
| Benchmark | Tiempo de arranque, CPU y disco (secuencial y aleatorio): host vs SharpnessVM vs VirtualBox 7 (el usuario lo instala después) |
| Código | 100 % Rust en el host (con crates de terceros). El usuario no programa: el orquestador (Claude Code, T-1) diseña, reparte e integra |
| Repo | Git local en `sharpnessd`, proyecto y binario `sharpnessvm`. El remoto lo crea el usuario después. **Sin licencia (privado)** |
| Autonomía | Avance autónomo. Solo se frena para pasos de admin (habilitar WHP, instalar VirtualBox). Demo corta al final de cada día |

## Arquitectura (workspace de cargo)

```
crates/
  hv/        trait Hypervisor + backend WHP (crate `windows`, WinHvPlatform)
  vmm/       memoria del invitado, hilos de vCPU, despacho de exits, bus PIO/MMIO
  devices/   serial, pci, virtio (blk, net), rtc, ioapic, framebuffer
  acpi/      generación de tablas ACPI
  disk/      imágenes raw sparse, GPT + FAT (crates gpt, fatfs)
  firmware/  UEFI no_std, target x86_64-unknown-none → ROM plana mapeada bajo los 4 GiB
  cli/       binario `sharpnessvm` (run, disk create, list)
  gui/       GPUI (lista de VMs, consola, pantalla)
bench/       scripts y resultados de benchmarks
```

Configuración de las VMs en TOML, en `%USERPROFILE%\SharpnessVM\<vm>\`.

## Cronograma

| Día | Hito | Demo |
|---|---|---|
| 1 | Workspace, WHP habilitado, `hv` + `vmm` básicos, vector de reset → stub → Rust 64 bits, UART | El firmware imprime "hola" por serie |
| 2 | Firmware: mapa de memoria, PCI, driver virtio-blk, lectura de GPT/FAT. Herramienta `disk create`. Prototipo de framebuffer en GPUI (riesgo) | El firmware lista los archivos de la ESP |
| 3 | Servicios EFI mínimos (Boot/Runtime Services, memory map, LoadImage, LoadFile2 para el initrd), menú de arranque | **Alpine hasta una shell** |
| 4 | ACPI + IOAPIC + varias vCPU, optimización de exits/E/S, primer benchmark | `nproc` = 4, números vs host |
| 5 | GUI con GPUI: lista de VMs, crear/arrancar/parar, consola serie | VM manejada desde la ventana |
| 6 | Framebuffer en la GUI, virtio-net + smoltcp (extra) | Consola gráfica, `ping` |
| 7 | Benchmark final vs VirtualBox, pulido, documentación | Informe de rendimiento |

## Reparto entre agentes

- **Orquestador (T-1, Claude Code):** `hv`, `vmm`, integración, revisiones y merges. La ruta crítica va en secuencia.
- **Claude Code:** `firmware` (desde el día 1, cuando existan el UART y el mapa de memoria), después ACPI.
- **Codex:** `disk` (GPT/FAT/raw sparse) + `bench`; después virtio-net + smoltcp.
- **Claude Code:** `gui` con GPUI (prototipo de framebuffer el día 2, GUI completa el día 5).

Cada agente trabaja en su propio git worktree y rama. El orquestador revisa e integra.

## Riesgos

- **Framebuffer en GPUI:** no hay actualización de textura en el lugar; hay que subir solo cuando cambia y liberar la imagen anterior (`drop_image`). Alternativa: un panel nativo de Direct3D 11.
- **EFI suficiente para el EFI stub de Linux:** hay que implementar justo lo necesario y loguear cada servicio que se llama.
- **WHP + varias vCPU + interrupciones:** depuración de APIC/IOAPIC. Primero se estabiliza con 1 vCPU.
- **Terminal:** los widgets existentes no apuntan a GPUI 0.3, así que se hace uno propio sobre `alacritty_terminal`.

## Roadmap (después de la semana)

Hecho: snapshots, pausar/reanudar, aceleración de GPU (virtio-gpu + virgl: OpenGL del invitado en la placa del host, ver `docs/gpu.md`).

Pendiente: Vulkan en el invitado (Venus), arranque desde ISO (El Torito, GRUB EFI), setup completo del firmware, BIOS legacy, backend AMD-V/SVM propio, kernel invitado compilado por nosotros, carpetas compartidas (virtio-fs), portapapeles, importar VDI/VMDK.
