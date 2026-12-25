window.NOTES={
 "finds": [
  [
   "El 65% de la CPU es Linux trabajando dentro de la VM",
   "No es código nuestro: es la función que le entrega el procesador a la VM. Del código nuestro, lo que más CPU usa es leer y escribir discos al crearlos.",
   "hv::whp::<WhpVcpu as Vcpu>::run"
  ],
  [
   "Crear un disco con Alpine hace 1,6 millones de lecturas y escrituras chicas",
   "Se van ahí 8,5 de los 11,7 segundos que tarda. Juntarlas en bloques grandes debería bajar mucho ese tiempo.",
   "disk::positioned_write"
  ],
  [
   "Leer datos sueltos por SATA es entre 9 y 60 veces más lento que por virtio",
   "Se vio en las cuatro comparaciones, con lecturas de 4 KB. Importa para Windows, que arranca desde SATA.",
   "devices::ahci::Worker::run"
  ],
  [
   "Mostrar la pantalla pide 7,4 MB nuevos por cada cuadro a 720p",
   "Son dos copias de la imagen que se tiran enseguida. Reusar la misma memoria evitaría esos pedidos.",
   "gui::screen::ScreenView::tick_picture"
  ],
  [
   "644 de las 1.231 funciones medidas tardan menos de 1 µs por llamada",
   "Es la duración típica: la mitad de sus llamadas tarda menos que eso. En esas funciones casi no hay nada para ganar.",
   null
  ],
  [
   "El 9% del programa de terminal es un buscador de texto para los mensajes de error",
   "Son 369 KB de 4,2 MB. Los trae env_logger y se pueden quitar desactivando una opción.",
   null
  ]
 ],
 "method": [
  "El código se midió tal como estaba el 25 de diciembre de 2026 a las 18:01, con los cambios sin guardar en git. Se hizo una copia y se le agregó un medidor al principio de cada función. Tu código no se modificó.",
  [
   "Se corrieron 16 usos reales: arrancar Linux, disco, red, SATA con DVD, escritorio 3D, la app con sus pruebas, snapshots y crear discos. El firmware se midió en tres de esos arranques.",
   "También se corrieron todos los tests, para las funciones que ningún uso real ejecuta.",
   "La PC era un Ryzen 5 7600 con 16 GB de RAM y una RTX 3060 Ti."
  ],
  "Qué tener en cuenta al leer los números:",
  [
   "La PC estaba ocupada: ps5-dump-forge y otra VM usaron los 12 hilos durante todas las corridas. Los tiempos de reloj salen inflados: con menos carga, arrancar Linux hasta el login tardó 4 s en vez de unos 20 s. Sirven para comparar funciones entre sí, no como velocidad final.",
   "El tiempo de CPU se ve menos afectado, porque Windows cuenta solo lo que usó cada hilo. Sale de una segunda corrida y es una estimación, sobre todo en funciones de menos de 1 µs.",
   "El medidor suma unos 33 ns por llamada. Ese costo se descuenta, pero en las funciones más chicas queda un error de algunos nanosegundos.",
   "Cada uso se midió una vez. Los tiempos cambian de una corrida a otra; la RAM y las llamadas cambian poco.",
   "La RAM por función es la que piden las funciones de Rust. No incluye la RAM de la VM, la de la placa de video ni la que piden Windows y sus drivers.",
   "Las funciones que genera una macro y las closures se cuentan dentro de la función que las contiene.",
   "El tamaño en el programa cuenta también el código que el compilador copió dentro de otras funciones."
  ]
 ]
};
