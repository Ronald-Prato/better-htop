# Ambiente

Ventana nativa wgpu: campo de luz y pulso triangular; solo CPU, temperatura y memoria disponible son números principales. La anomalía está al pie.

**Rust.** wgpu, winit, procfs y nvml-wrapper.

**Movimiento.** Amplitud y velocidad del campo siguen la carga; el triángulo y un pulso anuncian la anomalía.

**Compromiso.** Hilos, frecuencia, GPU, red, grupos e historial se ocultan y aparecerían en una vista de detalle bajo demanda; el disco solo en la anomalía.

**Métricas.** Nivel A: /proc/stat (CPU e hilos), k10temp (Tctl), scaling_cur_freq (frecuencia solicitada), /proc/meminfo, /proc/pressure/io, /proc/diskstats, /proc/net/dev, cgroup v2 y NVML. Grupos ilustrativos como porcentaje de toda la máquina: Chrome 6 %, Node 3 %, GNOME 2 %, MongoDB 1 %; suma 12 % ≤ CPU 14 %. Historia y red ilustrativas. Nivel B: ninguna dependencia.

Estado global propuesto: máximo de CPU total, memoria usada, GPU, PSI de E/S (some avg10) y temperatura CPU normalizada como clamp((Tctl − 40) / 50 × 100, 0, 100). CALMA < 25, OCUPADO 25–39, TENSO 40–69, CRÍTICO ≥ 70. La muestra alcanza TENSO por PSI de E/S 40 %. Añadir histéresis de 5 puntos y permanencia de 10 s. La forma acompaña al color: círculo, rombo, triángulo y octágono, respectivamente. No diagnostica el origen del bloqueo.
