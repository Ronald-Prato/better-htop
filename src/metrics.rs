//! System metrics collector.
//!
//! Runs on its own thread and keeps every procfs/sysfs file open, re-reading it with
//! `pread` at offset 0 into a reused buffer, so a sample costs a handful of syscalls and
//! no allocations beyond the snapshot it sends.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

/// One sample of everything the viewer shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// Whole-machine CPU busy percentage, 0–100.
    pub cpu_total: f32,
    /// Busy percentage of each logical CPU, 0–100.
    pub threads: Vec<f32>,
    /// CPU control temperature (Tctl on AMD, package on Intel), °C.
    pub temp_c: Option<f32>,
    pub mem_avail_gib: f32,
    /// Percentage of RAM in use (total − available).
    pub mem_used_pct: f32,
    /// Pressure stall "some avg10" percentages.
    pub psi_cpu: f32,
    pub psi_mem: f32,
    pub psi_io: f32,
    /// Busiest physical disk: share of wall time it had requests in flight, 0–100.
    pub disk_busy: f32,
    pub gpu_util: Option<f32>,
    /// Tasks blocked in uninterruptible sleep.
    pub blocked: u32,
}

impl Snapshot {
    /// I/O pressure that reflects real disk waits. On kernels before 6.10, threads idling in
    /// io_uring (Ghostty's event loop, for one) are counted as iowait, which can push PSI io
    /// to 90 %+ with an idle disk. Tasks cannot really stall on a disk that is not busy, so
    /// the disk's own busy time caps the PSI figure.
    pub fn io_pressure(&self) -> f32 {
        self.psi_io.min(self.disk_busy)
    }
}

/// A file kept open and re-read from the start on every sample.
struct ProcFile {
    file: File,
    buf: Vec<u8>,
}

impl ProcFile {
    fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self { file: File::open(path)?, buf: vec![0; 4096] })
    }

    fn read(&mut self) -> io::Result<&str> {
        let mut len = 0;
        loop {
            if len == self.buf.len() {
                self.buf.resize(self.buf.len() * 2, 0);
            }
            let n = self.file.read_at(&mut self.buf[len..], len as u64)?;
            if n == 0 {
                break;
            }
            len += n;
        }
        std::str::from_utf8(&self.buf[..len]).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

/// Cumulative jiffies of one CPU line in /proc/stat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTimes {
    pub busy: u64,
    pub total: u64,
}

impl CpuTimes {
    /// Busy percentage between two samples.
    pub fn usage_since(self, prev: CpuTimes) -> f32 {
        let total = self.total.saturating_sub(prev.total);
        if total == 0 {
            return 0.0;
        }
        let busy = self.busy.saturating_sub(prev.busy);
        (busy as f64 / total as f64 * 100.0) as f32
    }
}

fn parse_cpu_line(line: &str) -> Option<CpuTimes> {
    // user nice system idle iowait irq softirq steal (guest time is already inside user/nice)
    let mut f = [0u64; 8];
    let mut it = line.split_ascii_whitespace().skip(1);
    for slot in &mut f {
        *slot = it.next()?.parse().ok()?;
    }
    let total: u64 = f.iter().sum();
    let idle = f[3] + f[4];
    Some(CpuTimes { busy: total - idle, total })
}

/// Parses /proc/stat into the aggregate line, per-CPU lines (cleared and refilled) and
/// the number of blocked tasks.
pub fn parse_stat(text: &str, per_cpu: &mut Vec<CpuTimes>) -> (CpuTimes, u32) {
    per_cpu.clear();
    let mut total = CpuTimes::default();
    let mut blocked = 0;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("cpu") {
            if let Some(t) = parse_cpu_line(line) {
                if rest.starts_with(' ') {
                    total = t;
                } else {
                    per_cpu.push(t);
                }
            }
        } else if let Some(v) = line.strip_prefix("procs_blocked ") {
            blocked = v.trim().parse().unwrap_or(0);
        }
    }
    (total, blocked)
}

/// "some avg10" from a /proc/pressure/* file.
pub fn parse_psi_some_avg10(text: &str) -> f32 {
    text.lines()
        .find(|l| l.starts_with("some"))
        .and_then(|l| l.split_ascii_whitespace().find_map(|kv| kv.strip_prefix("avg10=")))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0)
}

/// (MemTotal, MemAvailable) in KiB.
pub fn parse_meminfo(text: &str) -> (u64, u64) {
    let mut total = 0;
    let mut avail = 0;
    for line in text.lines() {
        let field = |l: &str| l.split_ascii_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
        if line.starts_with("MemTotal:") {
            total = field(line);
        } else if line.starts_with("MemAvailable:") {
            avail = field(line);
            break;
        }
    }
    (total, avail)
}

/// Physical block devices (those backed by a device: no loop, dm or ram).
fn physical_disks() -> Vec<String> {
    let Ok(dir) = fs::read_dir("/sys/block") else { return Vec::new() };
    let mut v: Vec<String> = dir
        .flatten()
        .filter(|e| e.path().join("device").exists())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    v.sort();
    v
}

/// Milliseconds spent doing I/O (`io_ticks`) for each disk in `names`, in that order.
pub fn parse_disk_ticks(text: &str, names: &[String], out: &mut Vec<u64>) {
    out.clear();
    out.resize(names.len(), 0);
    for line in text.lines() {
        let mut f = line.split_ascii_whitespace();
        let Some(name) = f.nth(2) else { continue };
        if let Some(i) = names.iter().position(|n| n == name) {
            // after the name: 10 fields up to io_ticks (the 13th column overall)
            out[i] = f.nth(9).and_then(|v| v.parse().ok()).unwrap_or(0);
        }
    }
}

/// Finds the CPU temperature sensor: k10temp/zenpower Tctl on AMD, coretemp package on Intel.
fn find_cpu_temp() -> Option<PathBuf> {
    let mut found = None;
    for entry in fs::read_dir("/sys/class/hwmon").ok()?.flatten() {
        let dir = entry.path();
        let name = fs::read_to_string(dir.join("name")).unwrap_or_default();
        let rank = match name.trim() {
            "k10temp" | "zenpower" => 0,
            "coretemp" => 1,
            _ => continue,
        };
        let input = dir.join("temp1_input");
        if input.exists() && found.as_ref().is_none_or(|(r, _)| rank < *r) {
            found = Some((rank, input));
        }
    }
    found.map(|(_, p)| p)
}

struct Collector {
    stat: ProcFile,
    meminfo: ProcFile,
    psi: [Option<ProcFile>; 3],
    temp: Option<ProcFile>,
    diskstats: ProcFile,
    disks: Vec<String>,
    prev_ticks: Vec<u64>,
    cur_ticks: Vec<u64>,
    prev_at: Instant,
    nvml: Option<nvml_wrapper::Nvml>,
    prev_total: CpuTimes,
    prev_cpus: Vec<CpuTimes>,
    cur_cpus: Vec<CpuTimes>,
}

impl Collector {
    fn new() -> io::Result<Self> {
        let mut c = Self {
            stat: ProcFile::open("/proc/stat")?,
            meminfo: ProcFile::open("/proc/meminfo")?,
            psi: ["cpu", "memory", "io"].map(|k| ProcFile::open(format!("/proc/pressure/{k}")).ok()),
            temp: find_cpu_temp().and_then(|p| ProcFile::open(p).ok()),
            diskstats: ProcFile::open("/proc/diskstats")?,
            disks: physical_disks(),
            prev_ticks: Vec::new(),
            cur_ticks: Vec::new(),
            prev_at: Instant::now(),
            nvml: nvml_wrapper::Nvml::init().ok(),
            prev_total: CpuTimes::default(),
            prev_cpus: Vec::new(),
            cur_cpus: Vec::new(),
        };
        // Prime the CPU counters so the first real sample is a proper delta.
        let (total, _) = parse_stat(c.stat.read()?, &mut c.prev_cpus);
        c.prev_total = total;
        parse_disk_ticks(c.diskstats.read()?, &c.disks, &mut c.prev_ticks);
        c.prev_at = Instant::now();
        Ok(c)
    }

    /// Whole-GPU busy %. The viewer's own share is subtracted later by the renderer,
    /// which times its own work with GPU timestamps.
    fn gpu_util(&self) -> Option<f32> {
        let dev = self.nvml.as_ref()?.device_by_index(0).ok()?;
        Some(dev.utilization_rates().ok()?.gpu as f32)
    }

    fn sample(&mut self) -> io::Result<Snapshot> {
        let (total, blocked) = parse_stat(self.stat.read()?, &mut self.cur_cpus);
        let cpu_total = total.usage_since(self.prev_total);
        let threads = self
            .cur_cpus
            .iter()
            .zip(self.prev_cpus.iter().chain(std::iter::repeat(&CpuTimes::default())))
            .map(|(c, p)| c.usage_since(*p))
            .collect();
        self.prev_total = total;
        std::mem::swap(&mut self.prev_cpus, &mut self.cur_cpus);

        let now = Instant::now();
        let wall_ms = (now - self.prev_at).as_secs_f64() * 1000.0;
        self.prev_at = now;
        parse_disk_ticks(self.diskstats.read()?, &self.disks, &mut self.cur_ticks);
        let disk_busy = self
            .cur_ticks
            .iter()
            .zip(&self.prev_ticks)
            .map(|(c, p)| (c.saturating_sub(*p) as f64 / wall_ms.max(1.0) * 100.0).min(100.0) as f32)
            .fold(0.0, f32::max);
        std::mem::swap(&mut self.prev_ticks, &mut self.cur_ticks);

        let (mem_total, mem_avail) = parse_meminfo(self.meminfo.read()?);
        let mut psi = [0.0f32; 3];
        for (slot, file) in psi.iter_mut().zip(self.psi.iter_mut()) {
            if let Some(f) = file {
                *slot = f.read().map(parse_psi_some_avg10).unwrap_or(0.0);
            }
        }
        let temp_c = self
            .temp
            .as_mut()
            .and_then(|f| f.read().ok().and_then(|t| t.trim().parse::<f32>().ok()))
            .map(|milli| milli / 1000.0);
        let gpu_util = self.gpu_util();

        Ok(Snapshot {
            cpu_total,
            threads,
            temp_c,
            mem_avail_gib: mem_avail as f32 / (1024.0 * 1024.0),
            mem_used_pct: if mem_total > 0 { (1.0 - mem_avail as f32 / mem_total as f32) * 100.0 } else { 0.0 },
            psi_cpu: psi[0],
            psi_mem: psi[1],
            psi_io: psi[2],
            disk_busy,
            gpu_util,
            blocked,
        })
    }
}

/// Starts the collector thread. It stops by itself once the receiver is dropped.
pub fn spawn(interval: Duration, tx: Sender<Snapshot>) -> io::Result<()> {
    let mut collector = Collector::new()?;
    thread::Builder::new().name("metrics".into()).spawn(move || {
        loop {
            thread::sleep(interval);
            match collector.sample() {
                Ok(s) => {
                    if tx.send(s).is_err() {
                        break;
                    }
                }
                Err(e) => eprintln!("metrics: {e}"),
            }
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "cpu  100 0 50 800 50 0 0 0 0 0\n\
cpu0 60 0 20 400 20 0 0 0 0 0\n\
cpu1 40 0 30 400 30 0 0 0 0 0\n\
intr 1 2 3\nctxt 99\nprocs_running 3\nprocs_blocked 2\n";

    #[test]
    fn stat_splits_total_and_per_cpu() {
        let mut per = Vec::new();
        let (total, blocked) = parse_stat(STAT, &mut per);
        assert_eq!(total, CpuTimes { busy: 150, total: 1000 });
        assert_eq!(per.len(), 2);
        assert_eq!(per[0], CpuTimes { busy: 80, total: 500 });
        assert_eq!(blocked, 2);
    }

    #[test]
    fn usage_is_busy_over_total_delta() {
        let a = CpuTimes { busy: 100, total: 1000 };
        let b = CpuTimes { busy: 150, total: 1100 };
        assert!((b.usage_since(a) - 50.0).abs() < 1e-4);
        assert_eq!(a.usage_since(a), 0.0);
    }

    #[test]
    fn psi_reads_some_avg10() {
        let t = "some avg10=39.99 avg60=37.29 avg300=34.41 total=1\nfull avg10=34.00 avg60=31.03 avg300=28.10 total=2\n";
        assert!((parse_psi_some_avg10(t) - 39.99).abs() < 1e-4);
        assert_eq!(parse_psi_some_avg10(""), 0.0);
    }

    #[test]
    fn meminfo_reads_total_and_available() {
        let t = "MemTotal:       65752900 kB\nMemFree:        40264812 kB\nMemAvailable:   55862728 kB\n";
        assert_eq!(parse_meminfo(t), (65752900, 55862728));
    }

    #[test]
    fn disk_ticks_follow_the_requested_names() {
        let t = "   8       0 sda 716249 1008171 359819 1707230 1008536 907097 38747648 1175079 0 359887 1707480 0 0 0 0\n\
   7       0 loop0 1 2 3 4 5 6 7 8 0 9 10 0 0 0 0\n";
        let mut out = Vec::new();
        parse_disk_ticks(t, &["sda".to_string(), "nvme0n1".to_string()], &mut out);
        assert_eq!(out, vec![359887, 0]);
    }

    #[test]
    fn io_pressure_is_capped_by_disk_activity() {
        let idle = Snapshot { psi_io: 95.0, disk_busy: 0.3, ..Default::default() };
        assert!(idle.io_pressure() < 1.0);
        let busy = Snapshot { psi_io: 60.0, disk_busy: 100.0, ..Default::default() };
        assert_eq!(busy.io_pressure(), 60.0);
    }

    #[test]
    fn live_sample_on_this_machine() {
        let mut c = Collector::new().expect("procfs available");
        thread::sleep(Duration::from_millis(100));
        let s = c.sample().expect("sample");
        assert!(!s.threads.is_empty());
        assert!((0.0..=100.0).contains(&s.cpu_total));
        assert!(s.mem_avail_gib > 0.0);
    }
}
