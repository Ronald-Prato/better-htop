# better-htop

A system monitor you can read from across the room (the binary is called `ambiente`). A GPU particle field changes colour, speed and turbulence with the machine's state, with three big numbers in the middle: CPU usage, temperature and free memory. Written in Rust with wgpu, for Linux.

<img width="1296" alt="The four states of ambiente" src="https://github.com/user-attachments/assets/619c0303-8183-4134-97f9-e2c1de7a09d7" />

| Calm | Busy |
|---|---|
| <img alt="Calm" src="https://github.com/user-attachments/assets/bee47c26-1b40-4e79-b3f8-3cb9f7612325" /> | <img alt="Busy" src="https://github.com/user-attachments/assets/9d2f5a02-8dc8-48b6-9619-34c643cb46ee" /> |
| **Strained** | **Critical** |
| <img alt="Strained" src="https://github.com/user-attachments/assets/61c40752-0415-471a-819c-89b0741157f6" /> | <img alt="Critical" src="https://github.com/user-attachments/assets/3a078bc3-9a63-46d5-b9b3-cfaa70ee7bef" /> |

The state is the worst of CPU, temperature, memory, GPU and I/O pressure. Metrics come from `/proc`, `/sys` and NVML.

## Usage

```sh
cargo build --release
./target/release/ambiente                      # fullscreen on the primary monitor
./target/release/ambiente --monitor DP-0       # another monitor (see --list-monitors)
./target/release/ambiente --demo critical      # sample data: calm | busy | strained | critical
./target/release/ambiente --brightness 1.4     # dimmer particles (default 2)
./target/release/ambiente --help
```

Quit with `Esc` or `q`.

If it starts without a display in the environment (over SSH, from a service or an IDE terminal), it attaches to the desktop session already running on the machine, so the window opens on its monitor.

## Agents view

`agents/` is a companion view for a second monitor: a live map of the Claude Code sessions running on the machine, subagents included. Every agent is a mycelium colony that grows into free space as it works:

- **Hyphae** grow with each tool call, shaped by the kind of tool: reads branch finely, commands grow long and thick, edits bear fruit.
- **Sap** runs along the hyphae: towards the nucleus when the agent reads, out to the tips when it edits, runs commands or spawns agents.
- **Waves** of light spread through a colony on every event, and each colony has a heartbeat, faster while it works.
- **Spores** drift off the active tips; a caption shows briefly what each agent just did.
- Delegated agents grow near the agent that launched them, linked by a curve with packets flowing down it. Finished sessions fade out over 15 minutes.
- Hovering a colony shows its name, model, effort and how long it has been running.

<img width="1296" alt="Agents view" src="https://github.com/user-attachments/assets/b8c20770-46e0-4872-92d0-b514a2729450" />

```sh
agents/launch.sh            # starts the server and opens the view fullscreen on the left monitor
agents/launch.sh garden     # an alternative view: one plant per agent
```

`agents/server.py` (standard library only) reads `~/.claude*/sessions/` to know who is alive and tails each session's `.jsonl` transcript, sending compact events to the page over SSE on `127.0.0.1:47321`. The page draws on a 2D canvas: the grown mycelium is drawn once onto an accumulating layer, and only the moving parts are redrawn every frame (about 11% of one core on the GPU and renderer processes at 60 Hz). Add `#perf` to the URL to see fps and JS time per frame.

The transcript format is internal to Claude Code and not a stable API, so it may change between versions.
