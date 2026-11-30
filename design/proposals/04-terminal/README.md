# Terminal

Ghostty y ratatui: cuadrícula de 120 × 34 celdas monoespaciadas sin imágenes kitty; estado en bloques, historial braille y 16 hilos. Kitty opcional puede sustituir una región rectangular por una imagen.

**Rust.** ratatui, crossterm, procfs y nvml-wrapper.

**Movimiento.** La historia se desplaza por celdas.

**Compromiso.** Los números de la cuadrícula son más pequeños que en las vistas nativas; el estado en bloques domina. El valor principal de RAM se redondea a 54 GiB; el valor exacto 54,5 GiB figura en la última fila.

**Métricas.** Nivel A: /proc/stat (CPU e hilos), k10temp (Tctl), scaling_cur_freq (frecuencia solicitada), /proc/meminfo, /proc/pressure/io, /proc/diskstats, /proc/net/dev, cgroup v2 y NVML. Grupos ilustrativos como porcentaje de toda la máquina: Chrome 6 %, Node 3 %, GNOME 2 %, MongoDB 1 %; suma 12 % ≤ CPU 14 %. Historia y red ilustrativas. Nivel B: ninguna dependencia.

Estado global propuesto: máximo de CPU total, memoria usada, GPU, PSI de E/S (some avg10) y temperatura CPU normalizada como clamp((Tctl − 40) / 50 × 100, 0, 100). CALMA < 25, OCUPADO 25–39, TENSO 40–69, CRÍTICO ≥ 70. La muestra alcanza TENSO por PSI de E/S 40 %. Añadir histéresis de 5 puntos y permanencia de 10 s. La forma acompaña al color: círculo, rombo, triángulo y octágono, respectivamente. No diagnostica el origen del bloqueo.
