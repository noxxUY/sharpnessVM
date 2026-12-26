<p align="center">
  <img src="docs/brand/png/banner.png" alt="SharpnessVM: máquinas virtuales para Windows 11, escritas en Rust de punta a punta">
</p>

<p align="center">
  <a href="#inicio-rápido">Inicio rápido</a> ·
  <a href="#qué-hace-hoy">Qué hace hoy</a> ·
  <a href="#rendimiento">Rendimiento</a> ·
  <a href="#cómo-está-hecho">Cómo está hecho</a> ·
  <a href="#documentación">Documentación</a>
</p>

SharpnessVM corre Linux y Windows 11 en una ventana de Windows 11. El monitor de máquinas virtuales, el firmware UEFI, los dispositivos y la app son código propio en Rust. La virtualización del procesador la pone Windows Hypervisor Platform, así que convive con Hyper-V.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/app-dark.png">
    <img src="docs/screenshots/app-light.png" width="780" alt="La ventana principal: lista de máquinas a la izquierda, y a la derecha los datos y la vista previa de la que está elegida">
  </picture>
</p>

Cada máquina encendida se abre en su propia ventana:

<p align="center">
  <img src="docs/screenshots/app-vm.png" width="780" alt="Ventana de una máquina con el escritorio XFCE de Alpine Linux, y arriba una barra con pausar, reiniciar, detener, snapshot, teclas, captura, consola y pantalla completa">
</p>

Máquinas nuevas con Alpine, Windows 11 o el sistema que elijas, y todo se configura desde la app:

<p align="center">
  <img src="docs/screenshots/app-new.png" width="49%" alt="Diálogo Nueva máquina virtual con Windows 11 elegido: ISO, instalación automática, memoria, procesadores, disco y resolución">
  <img src="docs/screenshots/app-settings.png" width="49%" alt="Configuración de una máquina, sección Arranque: BIOS, idioma, contraseña, logo, menú de arranque, orden y arranque seguro">
</p>

Con F2 al encender se abre la BIOS. Lo que cambies ahí queda en la configuración de la app, y al revés:

<p align="center">
  <img src="docs/screenshots/bios-setup.png" width="780" alt="Configuración de la BIOS, página Avanzado: núcleos, virtualización, memoria, resolución, dispositivos y discos, con la explicación de cada opción a la derecha">
</p>

## Rendimiento

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/svg/bench-dark.svg">
  <img src="docs/brand/svg/bench-light.svg" alt="SharpnessVM contra VirtualBox 7: lectura al azar de 4 KB 16,8 veces más rápido, arranque 4,2, lectura secuencial 2,2, compilar Lua 1,2, CPU con 4 hilos 1,1, descarga de internet 1,0">
</picture>

Medido el 16/12/2026 en un Ryzen 5 7600 con Hyper-V activo, con la misma imagen de Alpine en las dos VMs. En esa PC VirtualBox también corre sobre el hypervisor de Windows. Las pruebas de disco usan la caché de Windows en los dos casos. CPU, memoria y red son un empate. Método, tablas completas y datos crudos: [bench/RESULTS.md](bench/RESULTS.md).

## Inicio rápido

Necesitás Windows 11 con **Windows Hypervisor Platform** habilitado, Rust estable (MSVC) y el target `x86_64-unknown-none`. Para compilar la app en release también hace falta `fxc.exe`, que viene con el Windows SDK.

```powershell
# 1. Firmware UEFI (una sola vez)
cd crates\firmware; cargo xtask; cd ..\..

# 2. Disco con Alpine Linux
cargo run --release -p disk --bin sharpnessvm-disk -- alpine-image --out vms\alpine.img

# 3. Arrancar en esta terminal (Ctrl+A y después X para detener)
cargo run --release -p sharpnessvm -- run --disk vms\alpine.img --mem 1G --cpus 4
```

Para usar la app con ventana:

```powershell
cargo build --release -p gui -p engine
target\release\sharpnessvm-gui.exe
```

Si algo no arranca, `cargo run --release -p sharpnessvm -- check` te dice si Windows Hypervisor Platform está habilitado.

<details>
<summary>Opciones de <code>run</code> y variables de entorno</summary>

| Opción | Para qué |
| --- | --- |
| `--boot-timeout <ms>` | Cuánto espera el menú de arranque |
| `--read-only` | No escribir en el disco |
| `--no-display` | Sin placa de video (el teclado PS/2 queda) |
| `--gpu` | Aceleración 3D |
| `--no-sound`, `--sound-file <wav>` | Sin placa de sonido, o grabar lo que suena en un archivo |
| `--nested` | Permitir máquinas virtuales adentro (experimental) |
| `--doorbells`, `--no-enlightenments` | Ajustes del hypervisor, para medir |
| `--debugcon <archivo>` | Guardar los mensajes del firmware |
| `SHARPNESSVM_STATS=1` | Estadísticas de la CPU virtual al terminar |
| `SHARPNESSVM_HOME` | Otra carpeta para las máquinas de la app (por defecto, `%USERPROFILE%\SharpnessVM`) |
| `GPUI_FXC_PATH` | Dónde está `fxc.exe`, si no se encuentra al compilar la app |

</details>

## Qué hace hoy

| | |
| --- | --- |
| **Windows 11** | Se instala solo desde una ISO en español, sin TPM. Con sonido. Dibuja con la CPU: DirectX anda de entrada y OpenGL con [un script](docs/windows/graphics.ps1). |
| **Pantalla y teclado** | Una ventana por máquina, de 640×480 a 2560×1440, o en pantalla completa. El mouse funciona sin captura; el teclado capturado incluye Alt+Tab y la tecla Windows. Ctrl derecho lo suelta. |
| **Aceleración 3D** | OpenGL de Linux sobre la placa de video de la PC, con virtio-gpu y Mesa. Sin Vulkan. Probada solo en NVIDIA. |
| **Snapshots** | Copias con nombre de los discos, incluso con la VM encendida. Guardan los discos, no la memoria. Se restauran con la VM apagada. |
| **Pausar y reanudar** | Congela las CPU y el reloj del invitado: la pausa no cuenta como tiempo perdido. |
| **Discos** | Virtio, SATA y DVD, en imágenes crudas que ocupan solo lo que se escribe. |
| **Red** | Salida a internet por NAT, sin instalar drivers en Windows, y puertos de la PC hacia la máquina. |
| **BIOS** | Memoria, núcleos, virtualización anidada, dispositivos, discos, reloj, orden de arranque y contraseña. F12 abre el menú de arranque. No tiene TPM. |
| **Arranque seguro** | Bloquea lo que no esté firmado con las claves de Microsoft, y podés permitir un sistema a mano. |
| **Idiomas** | Español, inglés, portugués, francés, alemán e italiano, en la app y en la BIOS. Usa el de Windows, o el que elijas. |
| **Temas** | Blanco o negro, según cómo esté Windows o fijo el que elijas. |
| **Terminal** | Las VMs también corren sin ventana, con `sharpnessvm run`. |

Los invitados probados son Alpine Linux y Windows 11.

## Cómo está hecho

| Crate | Qué hace |
| --- | --- |
| `crates/hv` | Abstracción del hypervisor y backend para WHP |
| `crates/vmm` | Construye la máquina y corre las CPU virtuales |
| `crates/devices` | Serie, PCI, virtio, pantalla, teclado y relojes |
| `crates/gpu` | Placa de video virtio-gpu |
| `crates/virgl`, `crates/tgsi` | OpenGL del invitado sobre la GPU de la PC |
| `crates/firmware` | Firmware UEFI `no_std`, del vector de reset a Linux |
| `crates/acpi` | Tablas ACPI, compartidas con el firmware |
| `crates/disk` | Imágenes de disco y descarga de Alpine |
| `crates/sound` | Placa de sonido |
| `crates/net` | Red virtio con NAT en modo usuario |
| `crates/i18n` | Los textos en cada idioma |
| `crates/library` | Definiciones de las VMs (`vm.toml`) |
| `crates/engine` | El motor: un proceso por VM, que sigue aunque cierres la app |
| `crates/gui` | La app, con GPUI |
| `crates/cli` | El comando `sharpnessvm` |

## Documentación

| Quiero | Leer |
| --- | --- |
| Entender la máquina virtual por dentro | [docs/platform.md](docs/platform.md) |
| Saber cómo funciona la app | [docs/gui.md](docs/gui.md) |
| Saber cómo corren las VMs en segundo plano | [docs/engine.md](docs/engine.md) |
| Instalar Windows 11 | [docs/windows.md](docs/windows.md) |
| Saber cómo funciona la aceleración 3D | [docs/gpu.md](docs/gpu.md) |
| Repetir el benchmark | [bench/README.md](bench/README.md) |
| Ver el plan y lo que sigue | [PLAN.md](PLAN.md) |
