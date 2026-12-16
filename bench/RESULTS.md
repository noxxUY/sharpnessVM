# Resultados del benchmark: SharpnessVM vs VirtualBox 7 vs Windows

Medido el 16/12/2026 en la misma PC: AMD Ryzen 5 7600 (6 núcleos, 12 hilos), 15 GB de RAM, Windows 11 con Hyper-V activo.
Cómo repetirlo: [`README.md`](README.md). Números crudos: [`results/2026-12-16/`](results/2026-12-16/).

## Resumen en una línea por tema

| Tema | Quién gana | Cuánto |
|---|---|---|
| **Arranque** | SharpnessVM | 1,8 s contra 7,7 s: **4 veces más rápido** |
| **CPU, 1 hilo** | Empate (SharpnessVM apenas arriba) | Las dos VMs a 92–100 % de Windows |
| **CPU, 4 hilos** | Empate (SharpnessVM apenas arriba) | primebench 9.768 vs 9.101; sysbench 7.470 vs 7.511 |
| **Memoria** | Empate | Cada una gana algunas pruebas; diferencias chicas |
| **Disco** | SharpnessVM, por mucho | Entre 1,6 y 45 veces más rápido según la prueba |
| **Red (descarga de internet)** | Empate | 5,90 s vs 5,86 s; la conexión es el límite |
| **Compilar un programa** | SharpnessVM | 9,0 s contra 11,1 s con las dos recién arrancadas: **19 % más rápido** (ver nota) |
| **Estabilidad** | SharpnessVM | VirtualBox se congeló varias veces durante las pruebas; SharpnessVM nunca |

## Qué se comparó

- **Las dos VMs corren sobre el mismo motor de Microsoft** (Hyper-V, vía la API "WHP"). VirtualBox lo confirma en su log
  (`HM: HMR3Init: Attempting fall back to NEM: AMD-V is not available`). Es la comparación justa: en esta PC VirtualBox
  no puede usar su propio hypervisor.
- **El mismo Linux, byte por byte:** la misma imagen de disco de Alpine 3.25.1 (kernel 7.3.9) en las dos.
- **La misma VM:** 1 GiB de RAM, 4 CPUs virtuales, disco de datos de 2 GiB, red virtio con NAT, consola serie.
  Única diferencia forzada: VirtualBox no tiene virtio-**blk**, así que usa virtio-**scsi** (lo más rápido que ofrece).
- **Los mismos programas:** `sysbench`, `fio` y `primebench` (un programa chico nuestro: el *mismo código* compilado
  para Windows y para Linux, así Windows también puede compararse).
- **Cada medición se repite 3 veces** (5 para arranque y red) después de una vuelta de calentamiento que se descarta.
  Las tablas muestran la **mediana** y, entre paréntesis, el mínimo y el máximo.

## Resultados

### Arranque (segundos desde que se prende la VM hasta que pide usuario; menos es mejor)

| | SharpnessVM | VirtualBox |
|---|---|---|
| Arranque | **1,84** (1,77–2,14) | 7,74 (7,64–7,91) |

Nuestro firmware es mínimo y arranca Linux directo. El de VirtualBox (EDK II) inicializa mucho más hardware.

### CPU (eventos por segundo; más es mejor)

| | Windows | SharpnessVM | VirtualBox |
|---|---|---|---|
| primebench, 1 hilo | 2.342 | 2.262 | 2.168 |
| primebench, 4 hilos | 7.051 (*) | **9.768** | 9.101 |
| sysbench, 1 hilo | – | **2.118** | 1.749 |
| sysbench, 4 hilos | – | 7.470 | 7.511 |

(*) Windows con 4 hilos sale *peor* que las VMs, y no es un error: el planificador de Windows tiende a poner dos hilos en
el mismo núcleo físico (cada núcleo tiene 2 "hilos de hardware") y deja otros núcleos libres. Lo comprobamos con el mismo
programa: dejando que Windows elija, ~7.250; atando cada hilo a un núcleo distinto, ~10.000; metiendo los 4 en 2
núcleos, ~5.400.

**Esto mismo le pasaba a SharpnessVM** y lo arreglamos durante el benchmark (ver "Mejora encontrada" más abajo).

### Memoria (MiB/s; más es mejor)

| | Windows | SharpnessVM | VirtualBox |
|---|---|---|---|
| primebench escritura, 1 hilo | 14.376 | 16.683 | **18.377** |
| primebench lectura, 1 hilo | 47.851 | 49.962 | **58.171** |
| primebench escritura, 4 hilos | 23.888 | 25.006 | **26.388** |
| primebench lectura, 4 hilos | 50.906 | 55.275 | **57.268** |
| sysbench escritura, 1 hilo | – | **26.264** | 22.155 |
| sysbench lectura, 1 hilo | – | **35.569** | 32.779 |
| sysbench escritura, 4 hilos | – | **74.049** | 60.376 |
| sysbench lectura, 4 hilos | – | 132.011 | **136.060** |

Empate: la memoria de las dos VMs la maneja el hardware directamente y ninguna agrega costo. Que las VMs superen a
Windows en primebench se explica por el reparto de núcleos de arriba y porque Linux y Windows manejan la memoria distinto.

### Disco (`fio`, disco de datos de 2 GiB; más IOPS/MiB/s es mejor, menos latencia es mejor)

| Prueba | SharpnessVM | VirtualBox | Ventaja |
|---|---|---|---|
| Escritura secuencial (bloques de 1 MB) | **2.071 MiB/s** | 1.316 MiB/s | 1,6× |
| Lectura secuencial (bloques de 1 MB) | **4.213 MiB/s** | 1.912 MiB/s | 2,2× |
| Lectura al azar de 4 KB, de a una | **68.143 IOPS** | 4.063 IOPS | 17× |
| Escritura al azar de 4 KB, de a una | **59.582 IOPS** | 4.237 IOPS | 14× |
| Lectura al azar de 4 KB, 32 pedidos en vuelo | **61.213 IOPS** | 19.875 IOPS | 3× |
| Escritura al azar de 4 KB, 32 pedidos en vuelo | **31.808 IOPS** | 20.810 IOPS | 1,5× |
| Lectura al azar de 4 KB, 4 procesos × 32 | **210.902 IOPS** | 4.640 IOPS | 45× |
| Latencia media, lectura al azar de a una | **14 µs** | 244 µs | 17× menos |
| Latencia media, escritura al azar de a una | **16 µs** | 234 µs | 15× menos |

Para tener una referencia, Windows mismo sobre un archivo en el mismo SSD hace 71.954 / 59.233 IOPS de a una y
309.714 IOPS con 4 procesos (con la caché de Windows activada, igual que las dos VMs). O sea: **SharpnessVM está casi a la
par de Windows en pedidos de a uno**, y a dos tercios con muchos pedidos en paralelo.

Por qué tanta diferencia: nuestro disco virtual atiende cada pedido en el momento, en el mismo hilo de la CPU virtual y
con una cola por CPU. VirtualBox pasa cada pedido por su emulación de SCSI y por otros hilos. Con 4 procesos a la vez
VirtualBox se cae a 4.640 IOPS: parece que sus colas se pisan entre sí.

Nota honesta: las dos VMs usan la caché de Windows (como viene por defecto en VirtualBox), así que estos números miden
sobre todo el "camino" del disco virtual, no el SSD.

### Red (bajar la ISO de Alpine de 378 MiB; segundos, menos es mejor)

| | Windows | SharpnessVM | VirtualBox |
|---|---|---|---|
| Descarga | 6,63 | 5,90 | 5,86 |
| Ping a internet (1.1.1.1), media | 12 ms | 13,2 ms | 12,8 ms |
| Ping a la puerta de enlace virtual | – | **0,10 ms** | 0,54 ms |

Empate: el límite es la conexión a internet, no la VM. La red interna de SharpnessVM responde 5 veces más rápido.

### Compilar un programa (Lua 5.4.7, 5 compilaciones seguidas con `make -j4`; segundos, menos es mejor)

| | SharpnessVM | VirtualBox |
|---|---|---|
| Compilación, VM recién arrancada (9 mediciones cada una, alternadas) | **9,0** (8,7–9,3) | 11,1 (9,9–13,4) |
| Corrida principal (ver abajo por qué no sirve para comparar) | 12,6 (12,5–12,9) | 9,1 (9,0–11,9) |

**Ganamos por 19 %, y con resultados mucho más parejos.** La primera versión de este informe decía lo contrario, y
estaba mal medido. En la corrida principal VirtualBox hizo cada parte en una VM recién arrancada (porque se colgaba en
las sesiones largas), mientras que SharpnessVM hizo todo seguido y compiló al final, después de 15 minutos de pruebas.
Repetimos la compilación con el mismo método para las dos, alternando entre una y otra. Detalle y datos crudos:
[`results/2026-12-16/compile-recheck/`](results/2026-12-16/compile-recheck/).

Lo que también vimos:
- Mientras compila, la CPU virtual casi no "sale" hacia nuestro programa (unas 550 veces por segundo, casi todas por la
  consola). No hay costo escondido ahí.
- **Queda una cosa abierta:** en una sesión larga, después de las pruebas de CPU y memoria, SharpnessVM compila más
  lento (10–12,6 s). Descartamos el calor del procesador y las "páginas grandes" de Linux. No sabemos si a VirtualBox le
  pasaría lo mismo, porque en sesiones largas se colgaba.

## Mejora encontrada durante el benchmark

La primera medición de SharpnessVM con 4 hilos daba ~7.150 en primebench, contra ~9.100 de VirtualBox. La causa era el
reparto de núcleos de Windows. Lo arreglamos en el código (`crates/vmm/src/placement.rs`): cada CPU virtual queda atada a
un núcleo físico propio, y si en la ventana hay varias VMs, los núcleos se reparten por turnos. Resultado:

| | Antes | Después |
|---|---|---|
| primebench, 4 hilos | 7.150 | **9.768** (+37 %) |
| sysbench, 4 hilos | 6.012 | **7.470** (+24 %) |
| primebench lectura de memoria, 1 hilo | 28.620 | **49.962** (+75 %) |
| Disco, lectura al azar de a una | 7.711 IOPS | **68.143 IOPS** (×9) |

Avisar a Windows "preferí este núcleo" (sin atar) no cambió nada; hizo falta atar. Se puede desactivar con la variable
de entorno `SHARPNESSVM_NO_PLACEMENT=1`. Límite: si corren 2 SharpnessVM en *procesos* separados (dos CLIs), cada uno
reparte por su cuenta y pueden caer en los mismos núcleos.

## Problemas de VirtualBox que aparecieron

1. **Se congela.** Con VirtualBox sobre Hyper-V el Linux invitado se congeló por completo varias veces (0 % de CPU, no
   responde a nada). `VBoxManage controlvm pause` + `resume` lo revive. Pasó con todas las opciones de reloj que probamos.
   El script detecta el congelamiento (el invitado manda un "latido" por segundo), lo revive y **descarta y repite** la
   medición afectada. En la corrida final no hubo congelamientos; en las anteriores, varios.
2. **Programas que no terminan.** La primera versión de primebench esperaba 10 segundos con `sleep` y después cortaba.
   En VirtualBox, con las 4 CPUs ocupadas, ese `sleep` **nunca despertaba** y el programa quedaba colgado. Lo cambiamos
   para que cada hilo mire el reloj él mismo (como hace sysbench) y volvimos a medir **los tres** (Windows, SharpnessVM y
   VirtualBox) con la versión nueva. Además, una vez un comando simple (`uname` y compañía) no terminó y hubo que
   cortarlo con Ctrl+C. En SharpnessVM no pasó nada de esto.
3. **El puerto serie pierde caracteres** si se le escribe rápido. El script le manda los comandos de a 4 letras.

## Qué no medimos o hay que tomar con cuidado

- **Gráficos:** nada. Ninguna de las dos tiene aceleración 3D en esta prueba.
- **Windows como invitado:** solo Linux.
- **Sesiones distintas:** VirtualBox hizo cada parte en una VM recién arrancada y SharpnessVM todo en una sesión. Para
  la compilación eso cambiaba el resultado y la volvimos a medir (arriba). Para CPU y memoria no influye, porque son
  las primeras pruebas de la sesión. Para disco y red tampoco: lo probamos midiendo la compilación después de cada una.
- **Una sola PC y un solo día.** Otra PC (sobre todo Intel) puede dar otros números.
- **El disco usa la caché de Windows en las dos VMs.** Sin caché, los números absolutos bajarían en las dos.
- **Latencia del disco:** mostramos solo la media. El percentil 99 que guarda `fio` mide una parte del camino que en
  SharpnessVM es casi cero (el pedido se completa al enviarse), así que no sirve para comparar.

## Próximos pasos sugeridos

1. Averiguar por qué SharpnessVM compila más lento al final de una sesión larga (después de las pruebas de CPU y
   memoria) que recién arrancada.
2. Que varias SharpnessVM en procesos distintos no compitan por los mismos núcleos.
3. Medir sin caché de Windows (`FILE_FLAG_NO_BUFFERING`) para ver el SSD real.
