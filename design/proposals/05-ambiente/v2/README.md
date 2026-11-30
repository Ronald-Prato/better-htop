# Ambiente v2: campo de flujo

Fondo procedural de partículas que siguen un campo de ruido simplex (como el flow field de referencia), con mezcla aditiva y estelas.

- **Color = estado**: cian (calma), azul violeta (ocupado), ámbar (tenso), rojo magenta (crítico). La figura sobre la palabra lo refuerza para daltónicos: círculo, rombo, triángulo, octágono.
- **Velocidad y turbulencia = carga**: el campo se acelera y se riza con la CPU.
- **16 hilos**: las partículas nacen en 16 emisores sobre el anillo central, cada uno en proporción a la carga de su hilo; el arco exterior marca la carga de cada hilo.
- **Anomalía de E/S**: aparece un remolino que se traga partículas (tareas bloqueadas), con su cifra al lado en blanco. Sin texto amarillo abajo.
- **3 cifras**: CPU, temperatura (Tctl), memoria libre.

Fuente principal: Oxanium Light (OFL). Etiquetas: JetBrains Mono. Alternativas probadas: Chakra Petch, Orbitron, Space Grotesk (`fuentes.png`).

Parámetros del HTML (`mockup.html`, animado): `?state=calm|busy|strained|critical&font=oxanium|chakra|orbitron|grotesk`.

Rust: ventana nativa a pantalla completa con `wgpu` (partículas en compute shader, estelas por acumulación con fade), `winit`, `glyphon` para texto, `procfs` y `nvml-wrapper` para datos.
