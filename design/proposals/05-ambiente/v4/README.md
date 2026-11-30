# Ambiente v4: una runa por estado

Igual que v3 (campo de flujo, 16 emisores por hilo, remolino de E/S, cifras sin etiqueta), pero en el centro ya no hay una palabra: hay una sola runa por estado, dibujada sobre una rejilla de 4×6 con brillo.

- **Calma**: un cuenco sobre un eje quieto, simétrico y abierto.
- **Ocupado**: un rombo atravesado por su eje, con chevrones de movimiento a los lados.
- **Tenso**: una fractura en zigzag entre dos medios corchetes que se separan.
- **Crítico**: un estallido de ejes cruzados con núcleo y anillo roto.

La silueta distingue el estado sin depender del color, así que se quitó la figura pequeña de v3.

Parámetros del HTML animado: `?state=calm|busy|strained|critical&unit=42` (`unit` = tamaño de la runa).
