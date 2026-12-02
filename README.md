# better-htop

A system monitor you can read from across the room (the binary is called `ambiente`). A GPU particle field changes colour with the machine's state and its shape with the load, with three big numbers in the middle: CPU usage, temperature and free memory. Written in Rust with wgpu, for Linux.

<img width="1296" alt="The four states of ambiente" src="https://github.com/user-attachments/assets/619c0303-8183-4134-97f9-e2c1de7a09d7" />

| Calm | Busy |
|---|---|
| <img alt="Calm" src="https://github.com/user-attachments/assets/bee47c26-1b40-4e79-b3f8-3cb9f7612325" /> | <img alt="Busy" src="https://github.com/user-attachments/assets/9d2f5a02-8dc8-48b6-9619-34c643cb46ee" /> |
| **Strained** | **Critical** |
| <img alt="Strained" src="https://github.com/user-attachments/assets/61c40752-0415-471a-819c-89b0741157f6" /> | <img alt="Critical" src="https://github.com/user-attachments/assets/3a078bc3-9a63-46d5-b9b3-cfaa70ee7bef" /> |

The state is the worst of CPU, temperature, memory, GPU and I/O pressure. Metrics come from `/proc`, `/sys` and NVML.

The colour follows that state. The shape of the field follows the raw numbers, continuously:

- **CPU load**: more particles, faster, more curl, shorter strokes and shorter trails. Calm draws long silky threads; load breaks them into quick dashes.
- **Temperature** (50 °C → 90 °C): a second, finer noise octave adds eddies inside the streams, the swirls get tighter (the field zooms in around the centre), and the field changes shape faster.
- **Memory in use**: more particles.
- **I/O pressure**: a vortex that swallows particles.

`--stats` prints these values every 5 seconds.

## Usage

```sh
cargo build --release
./target/release/ambiente                      # fullscreen on the primary monitor
./target/release/ambiente --monitor DP-0       # another monitor (see --list-monitors)
./target/release/ambiente --demo critical      # sample data: calm | busy | strained | critical
./target/release/ambiente --brightness 1.4     # dimmer particles (default 2)
./target/release/ambiente --particles 60000    # more particles at full load (default 40000)
./target/release/ambiente --help
```

Quit with `Esc` or `q`.

`./better-htop` opens both views at once: the [agents view](#agents-view) on the left monitor and ambiente on the primary one. It passes its arguments to ambiente, and quitting ambiente closes the agents window too. `--no-agents` opens only ambiente. To run it from anywhere, link it into your `PATH`: `ln -s "$PWD/better-htop" ~/.local/bin/better-htop`.

If it starts without a display in the environment (over SSH, from a service or an IDE terminal), it attaches to the desktop session already running on the machine, so the window opens on its monitor.

## Agents view

`agents/` is a companion view for a second monitor: a live map of the Claude Code sessions and Codex threads running on the machine, subagents included. Every session is a mycelium colony that grows into free space as it works:

<img width="1296" alt="Agents view: four sessions, two subagents as mushrooms, and neon spheres showing a commit, a test run, a Python script, an edit, an Asana call and a build" src="https://github.com/user-attachments/assets/7c2650e1-71d3-44b4-bdc5-c3c8373d0367" />

- **Hyphae** grow with each tool call, shaped by the kind of tool: reads branch finely, commands grow long and thick, edits bear fruit.
- **A neon sphere** rises with each event, showing what the agent just did as an icon painted on its surface. The sphere sways a little, so the icon bends like a fisheye; it fades in sliding up, stays while events keep coming, then slides up and fades out a few seconds later. It sits on the nucleus of a big colony, and above a small colony or a subagent's disc so it does not hide them.
- **Sap** runs along the hyphae: towards the nucleus when the agent reads, out to the tips when it edits, runs commands or spawns agents.
- **Waves** of light spread through a colony on every event, and each colony has a heartbeat, faster while it works. **Spores** drift off the active tips.
- **Resources**: the more CPU and memory a session's process tree uses, the thicker and brighter its hyphae, and a tree burning CPU sends embers up from the nucleus. Its heartbeat, sap and spores also quicken with the resources it uses and the events it sends.
- **Subagents are round colonies** of their own, contiguous to their parent: each one's hyphae grow radially inside a circle that touches the parent's hyphae near where it was working and sits tangent to its siblings' circles, so a delegating session grows a cluster of discs. The circle widens as the subagent works, its rim breathes with its heartbeat, and it releases its spores when it finishes. Sessions launched by another session grow near it, linked by a curve with packets flowing down it, and orbit their parent's nucleus as small motes while they work.
- **Leaves** grow on the hyphae of a colony that delegates (trifoliate ones for a workflow). While its subagents work, new leaves keep sprouting, sway and glow, and the oldest ones fall.
- Colonies fade in when they start or work again, and fade out once idle for 10 seconds.
- Hovering a colony shows its name, model, effort, how long it has been running, what it is doing now, and the CPU, memory and number of processes of its process tree. A Codex app-server runs several threads in one process, so its CPU is split among the threads in a turn and its memory evenly.

The icon comes from the tool call. `agents/server.py` (`action()`) splits shell commands into their parts, so `cd x && git commit` counts as a commit and `grep "git push"` as a search:

<img width="1000" alt="The icons: reading, searching, editing, commands, git, commits and pushes, pull requests, CI, tests, builds, installs, docker, cloud, databases, fetching, Python, Node, Rust, files, waiting, agents, workflows, skills, the browser, MCP tools such as Asana, Google Sheets and MongoDB, replies, prompts and errors" src="https://github.com/user-attachments/assets/deb36ab8-342e-4cf8-b0b9-9c44f63499d4" />

```sh
agents/launch.sh            # starts the server and opens the view fullscreen on the left monitor
agents/launch.sh garden     # an alternative view: one plant per agent
```

`agents/server.py` (standard library only) reads `~/.claude*/sessions/` to know which Claude Code sessions are alive and tails each session's `.jsonl` transcript. A Codex thread is alive while a `codex` process (the TUI or an app-server, such as the one T3 Code runs) holds its `~/.codex/sessions/**/rollout-*.jsonl` open, as `/proc/<pid>/fd` shows; its rollout is tailed the same way and its tool calls are reported under the matching Claude Code tool (a command as `Bash`, `apply_patch` as `Edit`, `spawn_agent` as `Agent`), so both look alike. Threads named in Codex take that name; the others, the first line of their first prompt. The server sends compact events to the page over SSE on `127.0.0.1:47321`, plus once a second the CPU and memory of each session's process tree (from `/proc`). The page draws on a 2D canvas: the grown mycelium is drawn once onto an accumulating layer, and only the moving parts are redrawn every frame (about 11% of one core on the GPU and renderer processes at 60 Hz). Add `#perf` to the URL to see fps and JS time per frame.

Icons: [Lucide](https://lucide.dev) (ISC) and [Simple Icons](https://simpleicons.org) (CC0), inlined in the page.

The transcript and rollout formats are internal to Claude Code and Codex and not stable APIs, so they may change between versions.
