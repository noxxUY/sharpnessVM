# SharpnessVM para agentes: plan

Acordado con el usuario el 2026-12-25. Sigue a `PLAN.md` (la primera semana).

**Objetivo:** la VM hecha para agentes. Un agente de IA crea máquinas virtuales y usa su escritorio como una persona, por un servidor MCP integrado. El usuario lo ve en vivo, puede tomar el control y todo se puede deshacer.

Ya existen servidores MCP para VirtualBox, Hyper-V, QEMU y Parallels, así que tener MCP no alcanza como diferencial. Lo nuestro es el conjunto: mapa de la pantalla para agentes, volver atrás con los programas abiertos, control compartido y GPU, sobre un virtualizador propio.

## Decisiones del usuario

| Tema | Decisión |
|---|---|
| Público | Desarrolladores que usan agentes (Claude Code, Codex, Cursor) |
| Prioridad | Que el agente use un escritorio completo |
| Invitados | Linux y Windows desde la primera versión |
| Interacción | Pantalla, teclado y mouse, más un ayudante instalado en el invitado. Sin ayudante, sigue andando por pantalla |
| Lo que ve el agente | Imagen más lista de elementos numerados que el usuario no ve |
| Al cerrar la ventana | Las VMs siguen en segundo plano, con ícono en la bandeja |
| Control | En vivo. Si el usuario toca el mouse o el teclado, el agente se frena hasta que le devuelven el control |
| Acceso a VMs | Libre en las que crea el agente; con permiso del usuario para las demás |
| Permisos adentro | Administrador en las VMs que creó |
| Origen de las VMs | Plantillas que se clonan. Linux: Debian con escritorio liviano. Windows: se arma en la PC del usuario con su ISO, no se distribuye. También se acepta una ISO propia |
| Al terminar | La VM se apaga y queda guardada, con aviso y limpieza fácil. El agente puede pedir una descartable |
| Volver atrás | Con todo el estado, incluida la RAM. Activo por defecto en las VMs de agentes, con el 3D opcional. Las dos cosas juntas, más adelante |
| Red | Por VM: internet segura (por defecto, sin acceso a la PC ni a la red local), red local o aislada |
| Archivos | Solo por carpetas que el usuario autoriza |
| Registro | Línea de tiempo con acciones y capturas, solo en la PC, y se puede borrar |
| 3D en Windows | Después del MCP y antes de publicar |
| Publicación | Código abierto y gratis. Sin fecha: la decide el usuario |
| Demo final | El agente prueba una app en Linux y Windows, encuentra un error, vuelve atrás y deja un informe con capturas |

## Decisiones técnicas

- El motor es un proceso aparte. La ventana, la línea de comandos y el MCP son clientes suyos.
- Todo es local: el MCP no se expone a internet ni a la red.
- Solo el usuario puede ampliar permisos (red, carpetas, VMs ajenas). El agente no tiene una herramienta para hacerlo.
- Mientras el usuario tiene el control, el agente no recibe pantalla ni teclas, y la línea de tiempo tampoco las guarda.
- Un solo agente maneja cada VM a la vez.
- Antes de arrancar una VM se revisa la RAM libre. Si no alcanza, el agente recibe un error claro.
- El contenido de la VM (pantalla, textos, archivos) no es de confianza para el motor ni para los permisos.
- El mapa sale de la accesibilidad del invitado (UI Automation en Windows, AT-SPI en Linux). Donde falte, se lee el texto de la imagen. Las marcas se dibujan solo en la copia que recibe el agente.
- Un botón "Conectar agente" configura Claude Code, Codex o Cursor.
- Pocas herramientas: crear, clonar, prender, apagar, ver, hacer clic, escribir, ejecutar comandos, copiar archivos, guardar un punto y volver.

## Etapas

| Etapa | Qué se hace | Está lista cuando |
|---|---|---|
| 0. Base estable | Windows estable y cambios pendientes guardados | Windows arranca, se usa y se apaga sin pantallas azules, y Linux sigue andando |
| 1. Motor aparte | VMs en segundo plano e ícono en la bandeja. Prueba chica de guardar y recuperar la RAM | Se cierra la ventana, la VM sigue y se vuelve a abrir donde estaba. Se sabe si la etapa 6 es viable |
| 2. MCP básico | Crear, prender, ver, hacer clic y escribir, con permisos y red segura | Claude Code abre un programa en Linux y en Windows usando solo la pantalla |
| 3. Plantillas y ayudante | Clones rápidos, comandos y carpetas autorizadas | El agente clona una VM, instala una app y devuelve un archivo |
| 4. Mapa para agentes | Elementos numerados y aviso de qué cambió | Completa las mismas tareas con menos errores que usando solo la imagen |
| 5. Vista en vivo | Cursor del agente, tomar el control y línea de tiempo | El usuario toca el mouse, el agente se frena, y sigue cuando se lo devuelven |
| 6. Volver atrás | Guardar y recuperar todo, incluida la RAM | Vuelve con los mismos programas abiertos, en Linux y Windows |
| 7. Demo completa | La demo final de punta a punta | Sale bien varias veces seguidas, sin ayuda |
| 8. 3D en Windows | Adaptar un driver (punto de partida: viogpu3d) y resolver la firma | Una app 3D usa la placa del host desde Windows |
| 9. Publicación | Instalador, revisión de seguridad, documentación y licencia | El usuario decide la fecha |

## Riesgos

1. **RAM (etapa 6):** hay que guardar el estado exacto de vCPUs, relojes, interrupciones y dispositivos. Por eso se prueba en la etapa 1. Resultado: es viable con Linux y con Windows 11; falta guardar el estado de los dispositivos ([detalle](ram-state.md)).
2. **3D en Windows (etapa 8):** viogpu3d es experimental y las versiones encontradas son para ARM64. Para distribuirlo hace falta la firma de Microsoft, que pide un certificado EV. Si no sale, el usuario elige entre esperar o publicar sin eso.
3. **RAM de la PC de desarrollo:** unos 15 GB. Si Linux y Windows no entran a la vez, la demo los prueba de a uno.

## Fuera de este plan

GPU passthrough y ocultar que es una VM (pedidos aparte, en T-16), Vulkan en el invitado, uso remoto o en la nube, y otros sistemas host.
