# Metrics inventory: what this Ubuntu box can track

Probed live on 2026-11-30 on the target machine. Values in "sample" are real readings from that moment.

## Machine

| Item | Value |
|---|---|
| CPU | AMD Ryzen 7 5800X3D, 8 cores / 16 threads, 96 MB L3 (3D V-Cache), 2.2–4.55 GHz, boost on |
| Freq driver / governor | `acpi-cpufreq` / `schedutil` (no amd-pstate, no EPP) |
| RAM | 62.7 GiB, swap 6.5 GiB partition (unused) |
| GPU | NVIDIA GeForce RTX 3050, 8 GB, proprietary driver (NVML available) |
| Disk | 1× Crucial BX500 1 TB SATA SSD (`sda`) |
| Network | `enp7s0` (wired) + docker0, a docker bridge, virbr0 |
| Board | ASUS PRIME B450M-A II |
| Kernel | 6.8.0-151-generic, cgroup v2, BTF present, `perf` and `bpftrace` installed |
| Displays | 2× 1920×1080 (HDMI-0 left with htop in Ghostty, DP-0 right), X11 / GNOME |
| Containers | docker (3 containers) |
| Rust toolchain | not installed yet (`cargo`/`rustc` missing → install with rustup) |

## Tier A: available now, no privileges

| Domain | Metric | Source | Sample |
|---|---|---|---|
| CPU | Per-thread usage split into user / nice / system / iowait / irq / softirq / steal | `/proc/stat` | 9–18 % per thread |
| CPU | Per-thread requested frequency | `/sys/devices/system/cpu/cpu*/cpufreq/scaling_cur_freq` | 4.25 GHz |
| CPU | Idle-state (C-state) residency per thread | `/sys/devices/system/cpu/cpu*/cpuidle/state*/time` | 3 states |
| CPU | Load average 1/5/15, running & blocked tasks, total tasks/threads | `/proc/loadavg`, `/proc/stat` | 4.67 / 3.56 / 3.21; 5 running, 2 blocked; 238 tasks, 1952 thr |
| CPU | Context switches/s, interrupts/s, forks/s, softirqs per type | `/proc/stat`, `/proc/softirqs`, `/proc/interrupts` | |
| CPU | Scheduler run-queue wait (time runnable but not running) per CPU and per process | `/proc/schedstat`, `/proc/<pid>/schedstat` | |
| Pressure (PSI) | cpu / memory / io, "some" and "full", avg10/60/300 | `/proc/pressure/*` | cpu some 0.6 %; mem 0 %; **io some 40 % / full 34 %** |
| Pressure (PSI) | Same per cgroup (user slice, each systemd service, each docker container) | `/sys/fs/cgroup/**/{cpu,memory,io}.pressure` | |
| Thermal | CPU Tctl and CCD temperature (no per-core temps on Zen 3) | hwmon `k10temp` | Tctl 67 °C, Tccd1 53.5 °C |
| GPU | Utilization, memory-controller utilization, VRAM used/total, temperature, power draw/limit, fan %, graphics/memory clocks, P-state, throttle reasons, PCIe throughput, encoder/decoder use | NVML (`nvml-wrapper` crate) | 19 %, 544 MiB / 8 GiB, 41 °C, 48 W / 115 W, fan 33 %, 1110 MHz, P3 |
| GPU | Per-process GPU usage (SM %, memory %) | NVML process utilization | Xorg 9 %, chrome 10 % |
| Memory | Used / available / cached / buffers / dirty / writeback, swap, page faults/s, major faults/s | `/proc/meminfo`, `/proc/vmstat` | 8.2 GiB used of 62.7 |
| Disk | IOPS, throughput read/write, busy %, queue depth, average latency | `/proc/diskstats`, `/sys/block/sda/stat` | |
| Disk | Filesystem usage per mount | `statvfs` | |
| Network | rx/tx bytes/s and packets/s, errors, drops per interface | `/proc/net/dev` | |
| Network | TCP connections by state, sockets in use, retransmits | `/proc/net/sockstat`, `/proc/net/snmp`, `/proc/net/tcp*` | 1486 sockets, 69 TCP in use |
| Processes | Per-process CPU %, RSS, threads, state, nice, command, start time, cumulative CPU time | `/proc/<pid>/*` | |
| Processes | Per-process disk I/O (own user's processes only) | `/proc/<pid>/io` | top writer: `node` (t3) 9.4 GB total |
| Grouping | Group processes by app (e.g. the ~30 Chrome renderers become one "Chrome"), by systemd unit or by docker container, with per-group CPU / memory / I/O / pressure | cgroup v2 `cpu.stat`, `memory.current`, `io.stat`, `*.pressure` | |
| System | Uptime, kernel, logged-in sessions | `/proc/uptime`, `uname` | 13 h uptime |

## Tier B: available after a one-time privilege setup

The viewer would run a tiny privileged collector (or get file capabilities / a udev rule) once; the UI itself stays unprivileged.

| Metric | Why it needs setup | How |
|---|---|---|
| CPU package power (W) and energy | RAPL `energy_uj` is root-only (mode 0400) | udev rule to make it readable, or `CAP_DAC_READ_SEARCH` |
| Total system power estimate | CPU RAPL + GPU NVML power | follows from the above |
| IPC, cycles, instructions, cache misses, **L3 miss rate** (interesting on a 3D V-Cache CPU), branch misses | `perf_event_paranoid` = 4 | `CAP_PERFMON` (`perf-event2` crate) |
| Real effective per-core clock | APERF/MPERF MSRs | `msr` module + root, or derived from perf cycles |
| Run-queue latency histogram, block-I/O latency histogram, off-CPU time, new-process (exec) events, TCP retransmits per process | eBPF, unprivileged BPF is disabled (=2) | `CAP_BPF` + `CAP_PERFMON` (`aya` or `libbpf-rs` crate); BTF is present |
| Disk health, SSD temperature, total bytes written | SMART needs root, `smartctl` not installed | `smartmontools` + privileged read |
| Per-process disk I/O for other users and root | `/proc/<pid>/io` is owner-only | `CAP_SYS_PTRACE` / root |
| Motherboard fans RPM, voltages, VRM temp | no Super I/O driver loaded on this ASUS board | try `modprobe nct6775` (may need `acpi_enforce_resources=lax`); uncertain |

## Tier C: not available / not worth it

- Per-core CPU temperature: Zen 3 desktop exposes only Tctl and one CCD sensor.
- Per-process power draw: no hardware source; could only be estimated.
- Vcore / PPT / TDC / EDC: only through the out-of-tree `ryzen_smu` module. Experimental, skip for v1.
- DRAM bandwidth: maybe through AMD data-fabric perf events; unverified, skip for v1.
- GPU fan RPM: NVML reports percent only.

## Current anomaly worth surfacing

I/O pressure is at ~40 % "some" / ~34 % "full", while the SSD itself is almost idle (busy time grew 13 ms in 2 s) and 2 tasks are blocked. This is the kind of signal htop does not show at all and the new viewer should make obvious.

## Prior art (open source)

| Tool | Language | Worth borrowing |
|---|---|---|
| htop | C | the per-thread bar layout the user is used to |
| btop++ | C++ | braille graphs, color gradients, overall aesthetic |
| bottom (`btm`) | Rust, ratatui | Rust TUI architecture, widget set |
| zenith | Rust | zoomable history charts, GPU panel |
| below (Meta) | Rust | cgroup-first view, PSI as a first-class metric, record & replay |
| bpftop (Netflix) | Rust | eBPF program stats in a TUI |
| nvtop | C | GPU history graphs |
| glances, atop, netdata | Python / C | breadth of metrics, alert thresholds |

Useful crates: `procfs`, `sysinfo`, `nvml-wrapper`, `perf-event2`, `aya` / `libbpf-rs`, `ratatui` (TUI), `wgpu` / `egui` / `iced` / `macroquad` (native GPU window).

## Rendering options

1. **TUI in Ghostty** (ratatui). Same place htop lives today. Ghostty supports the kitty graphics protocol, so a GPU-rendered central graphic can be drawn as a real image inside the terminal.
2. **Native fullscreen window** (wgpu + a small UI layer) on one monitor. Freedom for shaders, glow and smooth motion; the best fit for a futuristic centerpiece read from across the room.
