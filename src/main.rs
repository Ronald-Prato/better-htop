//! ambiente: a distance-readable system monitor.
//!
//! A procedural flow field whose colour follows the machine's overall state and whose shape
//! (particle count, speed, chaos, scale, stroke and trail length) follows CPU load, temperature
//! and memory, with three numbers in the middle: CPU %, temperature, free memory.

mod health;
mod metrics;
mod overlay;
mod render;
mod theme;

use health::{Cause, Hysteresis, Level};
use metrics::Snapshot;
use render::{FieldParams, Renderer};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use theme::{Rgb, lerp3, theme};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Fullscreen, Window, WindowId};

const HELP: &str = "ambiente: a system monitor you can read from across the room

USAGE: ambiente [options]

  --monitor <name|n>     monitor to show on (default: the primary one)
  --list-monitors        list the monitors and exit
  --windowed             normal window instead of fullscreen
  --fps <n>              frames per second (default: the monitor's refresh rate)
  --stats                print the real fps every 5 s
  --particles <n>        most particles (default 40000); how many move follows CPU and memory
  --interval <ms>        sampling interval (default 1000)
  --demo <state>         sample data: calm | busy | strained | critical
  --brightness <x>       particle brightness (default 2; 1 = dimmer)
  Esc or q               quit";

struct Args {
    monitor: Option<String>,
    list_monitors: bool,
    windowed: bool,
    fps: Option<u32>,
    stats: bool,
    particles: u32,
    interval: Duration,
    demo: Option<Level>,
    brightness: f32,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        monitor: None,
        list_monitors: false,
        windowed: false,
        fps: None,
        stats: false,
        particles: 40_000,
        interval: Duration::from_millis(1000),
        demo: None,
        brightness: 2.0,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut val = |name: &str| it.next().ok_or(format!("missing value for {name}"));
        match arg.as_str() {
            "--monitor" => a.monitor = Some(val("--monitor")?),
            "--list-monitors" => a.list_monitors = true,
            "--windowed" => a.windowed = true,
            "--fps" => a.fps = Some(val("--fps")?.parse::<u32>().map_err(|_| "--fps must be a number")?.max(1)),
            "--stats" => a.stats = true,
            "--particles" => {
                a.particles = val("--particles")?.parse().map_err(|_| "--particles must be a number")?;
                a.particles = a.particles.clamp(1_000, 2_000_000);
            }
            "--interval" => {
                let ms: u64 = val("--interval")?.parse().map_err(|_| "--interval must be a number")?;
                a.interval = Duration::from_millis(ms.max(100));
            }
            "--brightness" => {
                a.brightness = val("--brightness")?.parse().map_err(|_| "--brightness must be a number")?;
                a.brightness = a.brightness.clamp(0.2, 8.0);
            }
            "--demo" => {
                a.demo = Some(match val("--demo")?.as_str() {
                    "calm" => Level::Calm,
                    "busy" => Level::Busy,
                    "strained" => Level::Strained,
                    "critical" => Level::Critical,
                    other => return Err(format!("unknown state: {other}")),
                })
            }
            "-h" | "--help" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown option: {other}\n\n{HELP}")),
        }
    }
    Ok(a)
}

/// Fixed snapshots for reviewing each look without stressing the machine.
fn demo_snapshot(level: Level) -> Snapshot {
    let (cpu, temp, avail, threads, io, gpu): (f32, f32, f32, &[f32], f32, f32) = match level {
        Level::Calm => (6.0, 49.0, 57.1, &[4., 6., 3., 5., 8., 4., 6., 3., 5., 7., 4., 6., 3., 4., 5., 6.], 0.0, 3.0),
        Level::Busy => (38.0, 70.0, 49.8, &[41., 35., 52., 30., 44., 39., 28., 47., 36., 33., 40., 29., 45., 38., 31., 42.], 0.0, 15.0),
        Level::Strained => (14.0, 67.0, 54.5, &[10., 14., 16., 11., 16., 12., 13., 12., 14., 14., 18., 15., 10., 12., 9., 18.], 40.0, 20.0),
        Level::Critical => (92.0, 88.0, 21.4, &[95., 90., 97., 88., 93., 96., 91., 94., 89., 92., 98., 90., 94., 95., 87., 93.], 12.0, 30.0),
    };
    Snapshot {
        cpu_total: cpu,
        threads: threads.to_vec(),
        temp_c: Some(temp),
        mem_avail_gib: avail,
        mem_used_pct: (1.0 - avail / 62.7) * 100.0,
        psi_io: io,
        disk_busy: if io > 0.0 { 90.0 } else { 0.0 },
        gpu_util: Some(gpu),
        ..Default::default()
    }
}

/// Maps CPU temperature to 0–1 for the field's shape. Wider than `health::temp_score`, so
/// the field keeps moving across the normal range instead of only once the CPU runs hot.
fn heat(t: f32) -> f32 {
    ((t - 50.0) / 40.0).clamp(0.0, 1.0)
}

/// Shape of the flow field for a given load. The colour stays with the level (see `theme`);
/// these follow the raw signals continuously so the field breathes with the machine.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Dynamics {
    /// Share of the particle buffer that moves, 0–1.
    density: f32,
    /// Multiplies the level's speed.
    speed: f32,
    /// Added to the level's curl.
    curl: f32,
    /// Weight of the second, finer noise octave: eddies inside the streams.
    turbulence: f32,
    /// Multiplies the noise frequency: higher = smaller, tighter swirls.
    scale: f32,
    /// Multiplies how long each particle lives: long strokes when calm, dashes under load.
    stroke: f32,
    /// Share of the trails erased each frame at 60 Hz: lower = longer trails.
    fade: f32,
    /// Multiplies how fast the field itself changes shape.
    morph: f32,
}

/// `load` is CPU busy, `heat` comes from [`heat`], `mem` is RAM in use; all 0–1.
fn dynamics(load: f32, heat: f32, mem: f32) -> Dynamics {
    let (load, heat, mem) = (load.clamp(0.0, 1.0), heat.clamp(0.0, 1.0), mem.clamp(0.0, 1.0));
    Dynamics {
        density: (0.35 + 0.5 * load + 0.15 * mem).min(1.0),
        speed: 0.85 + 0.9 * load,
        curl: 0.45 * load + 0.35 * heat,
        turbulence: (0.1 + 0.55 * heat + 0.15 * load).min(1.0),
        scale: 0.75 + 0.85 * heat,
        stroke: 1.35 - 0.8 * load,
        fade: 0.02 + 0.03 * load,
        morph: 1.0 + 2.0 * heat,
    }
}

/// Smoothed visual state, advanced every frame.
struct Scene {
    hyst: Hysteresis,
    level: Level,
    cause: Option<Cause>,
    snap: Snapshot,
    last_sample: Option<Instant>,

    palette: [Rgb; 3],
    accent: Rgb,
    alpha: f32,
    speed: f32,
    curl: f32,
    cpu: f32,
    heat: f32,
    mem: f32,
    io: f32,
    vortex: f32,

    time: f32,
    time_z: f32,
    frame: u32,
}

impl Scene {
    fn new() -> Self {
        let t = theme(Level::Calm);
        Scene {
            hyst: Hysteresis::new(),
            level: Level::Calm,
            cause: None,
            snap: Snapshot::default(),
            last_sample: None,
            palette: t.colors,
            accent: t.accent,
            alpha: t.alpha,
            speed: t.speed,
            curl: t.curl,
            cpu: 0.0,
            heat: 0.0,
            mem: 0.0,
            io: 0.0,
            vortex: 0.0,
            time: 0.0,
            time_z: 0.0,
            frame: 0,
        }
    }

    fn on_snapshot(&mut self, s: Snapshot, now: Instant) {
        let elapsed = self.last_sample.map_or(Duration::ZERO, |t| now - t);
        self.last_sample = Some(now);
        let (score, cause) = health::score(&s);
        self.level = self.hyst.update(score, elapsed);
        self.cause = (self.level > Level::Calm).then_some(cause);
        self.snap = s;
    }

    fn advance(&mut self, dt: f32) {
        let ease = |rate: f32| 1.0 - (-dt * rate).exp();
        let t = theme(self.level);
        let k = ease(1.5);
        for (c, target) in self.palette.iter_mut().zip(t.colors) {
            *c = lerp3(*c, target, k);
        }
        self.accent = lerp3(self.accent, t.accent, k);
        self.alpha += (t.alpha - self.alpha) * k;
        self.speed += (t.speed - self.speed) * k;
        self.curl += (t.curl - self.curl) * k;
        self.cpu += (self.snap.cpu_total / 100.0 - self.cpu) * ease(4.0);
        // slower: the noise scale follows heat, and a fast change would look like a jump cut
        self.heat += (self.snap.temp_c.map_or(0.0, heat) - self.heat) * ease(0.8);
        self.mem += (self.snap.mem_used_pct / 100.0 - self.mem) * ease(1.0);
        let io = self.snap.io_pressure();
        self.io += (io / 100.0 - self.io) * ease(2.0);
        // the I/O vortex only forms once pressure is meaningful
        let show_vortex = if io >= 20.0 { 1.0 } else { 0.0 };
        self.vortex += (show_vortex - self.vortex) * ease(2.0);
    }

    fn params(&mut self, r: &Renderer, dt: f32) -> FieldParams {
        let l = r.layout;
        let (w, h) = r.size();
        let dt60 = (dt * 60.0).min(4.0);
        let d = dynamics(self.cpu, self.heat, self.mem);
        let speed = self.speed * d.speed;
        let curl = self.curl + d.curl;
        self.time += dt;
        self.time_z += 0.0025 * speed * d.morph * dt60;
        self.frame = self.frame.wrapping_add(1);
        let pal = |c: Rgb| [c[0], c[1], c[2], 1.0];
        let step = speed * 1.6 * l.s * dt60;
        let v = l.p(overlay::VORTEX[0], overlay::VORTEX[1]);
        let max = r.max_particles;
        let n = ((max as f32 * d.density).round() as u32).clamp(1, max);
        // More particles read as a denser field, but not linearly brighter; and since the
        // trails settle at about alpha / fade, longer trails get fainter strokes.
        let density_norm = (n as f32).powf(0.7) * (max as f32).powf(0.3);
        let alpha = self.alpha * 24_200.0 / density_norm * (d.fade / 0.028);
        FieldParams {
            res: [w as f32, h as f32],
            scale: l.s,
            time_z: self.time_z,
            center: l.p(overlay::CENTER[0], overlay::CENTER[1]),
            step,
            vortex: [v[0], v[1], overlay::VORTEX[2] * l.s, self.io * self.vortex],
            curl,
            noise_f: 0.0016 * d.scale / l.s,
            seed: self.frame,
            n_particles: n,
            alpha,
            dt60,
            fade: 1.0 - (1.0 - d.fade).powf(dt60),
            gain: 1.0,
            time: self.time,
            palette: [pal(self.palette[0]), pal(self.palette[1]), pal(self.palette[2])],
            chaos: [d.turbulence, d.stroke, 0.0, 0.0],
        }
    }

    /// Pushes numbers and colours into the labels; returns true if anything changed.
    fn update_labels(&self, r: &mut Renderer) -> bool {
        let s = &self.snap;
        let ink = theme::INK;
        let color = |c: Cause| if self.cause == Some(c) { self.accent } else { ink };
        let values = [
            (format!("{:.0}", s.cpu_total), color(Cause::Cpu)),
            (s.temp_c.map_or("--".into(), |t| format!("{t:.0}")), color(Cause::Temp)),
            (format!("{:.1}", s.mem_avail_gib), color(Cause::Mem)),
        ];
        let mut changed = false;
        for (label, (value, c)) in r.labels.iter_mut().zip(values) {
            let moved = (0..3).any(|i| (label.color[i] - c[i]).abs() > 0.004);
            if label.value != value || moved {
                label.value = value;
                label.color = c;
                changed = true;
            }
        }
        changed
    }
}

/// Writes the local date and time into the top label, e.g. "Mon 30/11 · 12:15pm";
/// returns true if it changed (once a minute).
fn update_clock(r: &mut Renderer) -> bool {
    use chrono::{Datelike, Timelike};
    let t = chrono::Local::now();
    let (pm, hour) = t.hour12();
    let text = format!(
        "{} {:02}/{:02}  ·  {}:{:02}{}",
        t.weekday(),
        t.day(),
        t.month(),
        hour,
        t.minute(),
        if pm { "pm" } else { "am" }
    );
    let label = &mut r.labels[render::CLOCK];
    if label.value == text {
        return false;
    }
    label.value = text;
    label.color = lerp3([0.0; 3], theme::INK, 0.72);
    true
}

struct App {
    args: Args,
    rx: Receiver<Snapshot>,
    /// Handed to the data thread once the GPU is up (see `resumed`).
    tx: Option<Sender<Snapshot>>,
    renderer: Option<Renderer>,
    scene: Scene,
    last_frame: Instant,
    next_frame: Instant,
    fps: u32,
    stats: (u32, Instant),
    /// Next time to refresh the date and time at the top.
    clock_at: Instant,
}

impl App {
    fn start_data(&mut self) {
        let Some(tx) = self.tx.take() else { return };
        if let Some(level) = self.args.demo {
            let interval = self.args.interval;
            std::thread::spawn(move || {
                while tx.send(demo_snapshot(level)).is_ok() {
                    std::thread::sleep(interval);
                }
            });
        } else if let Err(e) = metrics::spawn(self.args.interval, tx) {
            eprintln!("could not read the metrics: {e}");
            std::process::exit(1);
        }
    }

    fn frame(&mut self) {
        let Some(r) = self.renderer.as_mut() else { return };
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;

        while let Ok(mut s) = self.rx.try_recv() {
            // Don't let our own drawing count as machine load.
            if let (Some(g), Some(own)) = (s.gpu_util, r.own_gpu_frac()) {
                s.gpu_util = Some((g - own * 100.0).max(0.0));
            }
            self.scene.on_snapshot(s, now);
        }
        self.scene.advance(dt);
        if self.scene.update_labels(r) {
            r.mark_text_dirty();
        }
        if now >= self.clock_at {
            self.clock_at = now + Duration::from_secs(1);
            if update_clock(r) {
                r.mark_text_dirty();
            }
        }
        let mut params = self.scene.params(r, dt);
        params.gain = self.args.brightness;
        r.render(&params);
        if self.args.stats {
            self.stats.0 += 1;
            let secs = (now - self.stats.1).as_secs_f32();
            if secs >= 5.0 {
                let sn = &self.scene.snap;
                let (score, cause) = health::score(sn);
                let sc = &self.scene;
                let d = dynamics(sc.cpu, sc.heat, sc.mem);
                eprintln!(
                    "field: {:.0} particles · speed ×{:.2} · curl +{:.2} · turbulence {:.2} · scale ×{:.2} · strokes ×{:.2} · fade {:.3} · morph ×{:.2}",
                    r.max_particles as f32 * d.density,
                    d.speed,
                    d.curl,
                    d.turbulence,
                    d.scale,
                    d.stroke,
                    d.fade,
                    d.morph
                );
                eprintln!(
                    "{:.1} fps · {:?} (score {score:.0}, {cause:?}) · cpu {:.0} temp {:?} other gpu {:?} (own {:.0} %) psi_io {:.0} disk {:.1}",
                    self.stats.0 as f32 / secs,
                    self.scene.level,
                    sn.cpu_total,
                    sn.temp_c,
                    sn.gpu_util,
                    r.own_gpu_frac().unwrap_or(0.0) * 100.0,
                    sn.psi_io,
                    sn.disk_busy
                );
                self.stats = (0, now);
            }
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.renderer.is_some() {
            return;
        }
        let monitors: Vec<_> = el.available_monitors().collect();
        if self.args.list_monitors {
            for (i, m) in monitors.iter().enumerate() {
                let p = m.position();
                let s = m.size();
                println!("{i}: {} {}x{} at +{}+{}", m.name().unwrap_or_default(), s.width, s.height, p.x, p.y);
            }
            el.exit();
            return;
        }
        let chosen = match &self.args.monitor {
            Some(want) => monitors
                .iter()
                .enumerate()
                .find(|(i, m)| want.parse::<usize>().ok() == Some(*i) || m.name().is_some_and(|n| n.contains(want.as_str())))
                .map(|(_, m)| m.clone()),
            None => el.primary_monitor().or_else(|| monitors.first().cloned()),
        };
        // Match the monitor's refresh rate unless told otherwise.
        let hz = chosen.as_ref().and_then(|m| m.refresh_rate_millihertz()).map(|mhz| (mhz as f64 / 1000.0).round() as u32);
        self.fps = self.args.fps.or(hz).unwrap_or(60).max(1);
        if self.args.stats {
            eprintln!(
                "monitor: {} · {} fps",
                chosen.as_ref().and_then(|m| m.name()).unwrap_or_default(),
                self.fps
            );
        }
        let mut attrs = Window::default_attributes().with_title("ambiente");
        if self.args.windowed {
            attrs = attrs.with_inner_size(winit::dpi::PhysicalSize::new(1280, 720));
        } else {
            attrs = attrs.with_fullscreen(Some(Fullscreen::Borderless(chosen.clone())));
        }
        let window = Arc::new(el.create_window(attrs).expect("create window"));
        window.set_cursor_visible(false);
        // On X11 the NVIDIA driver vsyncs to a single output, by default the slowest one, so a
        // 200 Hz monitor next to a 60 Hz one would run at 60. Point it at our monitor. This
        // runs before any other thread exists, so changing the environment is safe.
        if std::env::var_os("__GL_SYNC_DISPLAY_DEVICE").is_none()
            && let Some(name) = chosen.as_ref().and_then(|m| m.name())
        {
            unsafe { std::env::set_var("__GL_SYNC_DISPLAY_DEVICE", name) };
        }
        let renderer = pollster::block_on(Renderer::new(window, el.owned_display_handle(), self.args.particles));
        self.renderer = Some(renderer);
        self.start_data();
        self.last_frame = Instant::now();
        self.next_frame = self.last_frame;
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                match event.logical_key.as_ref() {
                    Key::Named(NamedKey::Escape) | Key::Character("q") => el.exit(),
                    _ => {}
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(r) = self.renderer.as_mut() {
                    r.resize(size.width, size.height);
                }
            }
            WindowEvent::RedrawRequested => self.frame(),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let Some(r) = self.renderer.as_ref() else { return };
        let period = Duration::from_secs_f64(1.0 / self.fps as f64);
        let now = Instant::now();
        if now >= self.next_frame {
            r.window().request_redraw();
            self.next_frame += period;
            if self.next_frame < now {
                self.next_frame = now + period;
            }
        }
        el.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
    }
}

/// When launched without a display (SSH, a service, an IDE terminal), point at the graphical
/// session already running on this machine, so the window opens on its monitor.
#[cfg(target_os = "linux")]
fn attach_to_local_desktop() {
    use std::env;
    use std::path::{Path, PathBuf};
    let set = |k: &str| env::var_os(k).is_some_and(|v| !v.is_empty());
    if set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET") || set("DISPLAY") {
        return;
    }
    let runtime = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", unsafe { libc_getuid() })));
    let first = |dir: &Path, prefix: &str| -> Option<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .ok()?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.starts_with(prefix) && !n.ends_with(".lock"))
            .collect();
        names.sort();
        names.into_iter().next()
    };
    // Safety: called at the top of main, before any other thread exists.
    if let Some(sock) = first(&runtime, "wayland-") {
        unsafe { env::set_var("WAYLAND_DISPLAY", &sock) };
        eprintln!("ambiente: no display in the environment; using WAYLAND_DISPLAY={sock}");
    } else if let Some(x) = first(Path::new("/tmp/.X11-unix"), "X") {
        let display = format!(":{}", &x[1..]);
        unsafe { env::set_var("DISPLAY", &display) };
        if !set("XAUTHORITY") {
            let gdm = runtime.join("gdm/Xauthority");
            if gdm.exists() {
                unsafe { env::set_var("XAUTHORITY", gdm) };
            }
        }
        eprintln!("ambiente: no display in the environment; using DISPLAY={display}");
    }
}

#[cfg(not(target_os = "linux"))]
fn attach_to_local_desktop() {}

#[cfg(target_os = "linux")]
unsafe extern "C" {
    #[link_name = "getuid"]
    fn libc_getuid() -> u32;
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    attach_to_local_desktop();
    let (tx, rx) = mpsc::channel();
    let event_loop = match EventLoop::new() {
        Ok(el) => el,
        Err(e) => {
            eprintln!(
                "ambiente: no display to connect to ({e}).\n\
                 Run it from a desktop terminal, or name the display: DISPLAY=:1 ambiente"
            );
            std::process::exit(1);
        }
    };
    let mut app = App {
        args,
        rx,
        tx: Some(tx),
        renderer: None,
        scene: Scene::new(),
        last_frame: Instant::now(),
        next_frame: Instant::now(),
        fps: 60,
        stats: (0, Instant::now()),
        clock_at: Instant::now(),
    };
    event_loop.run_app(&mut app).expect("run");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_makes_the_field_denser_faster_and_choppier() {
        let idle = dynamics(0.05, 0.0, 0.2);
        let busy = dynamics(0.95, 0.0, 0.2);
        assert!(busy.density > idle.density + 0.4);
        assert!(busy.speed > idle.speed);
        assert!(busy.stroke < idle.stroke, "shorter strokes under load");
        assert!(busy.fade > idle.fade, "shorter trails under load");
        assert!(busy.curl > idle.curl);
    }

    #[test]
    fn heat_brings_chaos_and_tighter_swirls() {
        let cool = dynamics(0.1, heat(45.0), 0.2);
        let hot = dynamics(0.1, heat(88.0), 0.2);
        assert!(hot.turbulence > cool.turbulence + 0.4);
        assert!(hot.scale > cool.scale * 2.0);
        assert!(hot.morph > cool.morph);
    }

    #[test]
    fn memory_adds_particles() {
        assert!(dynamics(0.1, 0.0, 0.9).density > dynamics(0.1, 0.0, 0.1).density);
    }

    #[test]
    fn stays_in_range_at_the_extremes() {
        for d in [dynamics(-1.0, -1.0, -1.0), dynamics(2.0, 2.0, 2.0)] {
            assert!((0.35..=1.0).contains(&d.density));
            assert!((0.0..=1.0).contains(&d.turbulence));
            assert!(d.stroke > 0.5 && d.fade < 0.06);
        }
    }
}
