# Panal

Ventana nativa: hexágono central con estado y 16 celdas de hilos en dos coronas. Relleno de 0 a 25 % saturado desde 25 %; borde indica frecuencia solicitada relativa. Recursos e historial alrededor.

**Rust.** wgpu, winit, procfs y nvml-wrapper.

**Movimiento.** La neblina térmica cambia con Tctl y las celdas se rellenan suavemente.

**Compromiso.** Las señales de memoria, GPU, disco, red y temperatura están alrededor y no en hexágonos exteriores, para mantener grandes los hilos.

**Métricas.** Nivel A: /proc/stat (CPU e hilos), k10temp (Tctl), scaling_cur_freq (frecuencia solicitada), /proc/meminfo, /proc/pressure/io, /proc/diskstats, /proc/net/dev, cgroup v2 y NVML. Grupos ilustrativos como porcentaje de toda la máquina: Chrome 6 %, Node 3 %, GNOME 2 %, MongoDB 1 %; suma 12 % ≤ CPU 14 %. Historia y red ilustrativas. Nivel B: ninguna dependencia.

Estado global propuesto: máximo de CPU total, memoria usada, GPU, PSI de E/S (some avg10) y temperatura CPU normalizada como clamp((Tctl − 40) / 50 × 100, 0, 100). CALMA < 25, OCUPADO 25–39, TENSO 40–69, CRÍTICO ≥ 70. La muestra alcanza TENSO por PSI de E/S 40 %. Añadir histéresis de 5 puntos y permanencia de 10 s. La forma acompaña al color: círculo, rombo, triángulo y octágono, respectivamente. No diagnostica el origen del bloqueo.
