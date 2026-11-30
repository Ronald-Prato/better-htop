# better-htop

Monitor de sistema para ver de lejos (el binario se llama `ambiente`). Un campo de partículas en la GPU cambia de color, velocidad y turbulencia según el estado de la máquina, con tres cifras grandes en el centro: uso de CPU, temperatura y memoria libre. Está hecho en Rust con wgpu y funciona en Linux.

<img width="1296" alt="Los cuatro estados de ambiente" src="https://github.com/user-attachments/assets/e1fbbb81-5a6c-47c6-b831-aecbb574e1c6" />

| Calma | Ocupado |
|---|---|
| <img alt="Calma" src="https://github.com/user-attachments/assets/274bacd7-fbd8-4777-b44f-70182421d904" /> | <img alt="Ocupado" src="https://github.com/user-attachments/assets/d3635f4f-b980-4156-856c-35f9d03b9473" /> |
| **Tenso** | **Crítico** |
| <img alt="Tenso" src="https://github.com/user-attachments/assets/7102fb10-162f-4219-a745-1169c1dea527" /> | <img alt="Crítico" src="https://github.com/user-attachments/assets/4592b805-d694-4db3-85b1-675cefae19b4" /> |

El estado es el peor valor entre CPU, temperatura, memoria, GPU y presión de E/S. Las métricas salen de `/proc`, `/sys` y NVML.

## Uso

```sh
cargo build --release
./target/release/ambiente                 # pantalla completa en el monitor principal
./target/release/ambiente --monitor DP-0  # otro monitor (ver --list-monitors)
./target/release/ambiente --demo critical # datos de ejemplo: calm | busy | strained | critical
./target/release/ambiente --help
```

Sal con `Esc` o `q`.
