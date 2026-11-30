//! Turns a metrics snapshot into one overall level (calm → critical) and its cause.

use crate::metrics::Snapshot;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Calm,
    Busy,
    Strained,
    Critical,
}

impl Level {
    /// Score at which this level starts.
    fn floor(self) -> f32 {
        match self {
            Level::Calm => 0.0,
            Level::Busy => 25.0,
            Level::Strained => 40.0,
            Level::Critical => 70.0,
        }
    }

    pub fn from_score(score: f32) -> Level {
        if score >= 70.0 {
            Level::Critical
        } else if score >= 40.0 {
            Level::Strained
        } else if score >= 25.0 {
            Level::Busy
        } else {
            Level::Calm
        }
    }

    fn below(self) -> Level {
        match self {
            Level::Critical => Level::Strained,
            Level::Strained => Level::Busy,
            _ => Level::Calm,
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

/// Which signal drives the score.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Cpu,
    Temp,
    Mem,
    Gpu,
    Io,
}

/// Maps CPU temperature to 0–100: 65 °C and below is 0, 90 °C is 100.
/// (A 5800X3D idles warm, so the scale starts where heat starts to mean something.)
pub fn temp_score(t: f32) -> f32 {
    ((t - 65.0) / 25.0 * 100.0).clamp(0.0, 100.0)
}

/// Maps GPU busy % to 0–100: light use (desktop, video, this viewer's presentation
/// overhead, which NVML partly books to Xorg) doesn't count; sustained heavy use does.
pub fn gpu_score(util: f32) -> f32 {
    ((util - 30.0) / 70.0 * 100.0).clamp(0.0, 100.0)
}

/// The overall score is the worst of the individual signals.
pub fn score(s: &Snapshot) -> (f32, Cause) {
    let candidates = [
        (s.cpu_total.max(s.psi_cpu), Cause::Cpu),
        (s.temp_c.map(temp_score).unwrap_or(0.0), Cause::Temp),
        (s.mem_used_pct.max(s.psi_mem), Cause::Mem),
        (s.gpu_util.map(gpu_score).unwrap_or(0.0), Cause::Gpu),
        (s.io_pressure(), Cause::Io),
    ];
    candidates
        .into_iter()
        .fold((0.0, Cause::Cpu), |best, c| if c.0 > best.0 { c } else { best })
}

/// Rises immediately, falls one level at a time only after the score has stayed
/// `MARGIN` points under the current level for `HOLD`, so the display never flickers.
pub struct Hysteresis {
    level: Level,
    below_for: Duration,
}

const MARGIN: f32 = 5.0;
const HOLD: Duration = Duration::from_secs(5);

impl Hysteresis {
    pub fn new() -> Self {
        Self { level: Level::Calm, below_for: Duration::ZERO }
    }

    pub fn update(&mut self, score: f32, elapsed: Duration) -> Level {
        let target = Level::from_score(score);
        if target > self.level {
            self.level = target;
            self.below_for = Duration::ZERO;
        } else if target < self.level && score < self.level.floor() - MARGIN {
            self.below_for += elapsed;
            if self.below_for >= HOLD {
                self.level = self.level.below();
                self.below_for = Duration::ZERO;
            }
        } else {
            self.below_for = Duration::ZERO;
        }
        self.level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap() -> Snapshot {
        Snapshot { cpu_total: 14.0, temp_c: Some(67.0), mem_used_pct: 13.0, psi_io: 40.0, disk_busy: 85.0, gpu_util: Some(20.0), ..Default::default() }
    }

    #[test]
    fn levels_by_threshold() {
        assert_eq!(Level::from_score(10.0), Level::Calm);
        assert_eq!(Level::from_score(25.0), Level::Busy);
        assert_eq!(Level::from_score(45.0), Level::Strained);
        assert_eq!(Level::from_score(70.0), Level::Critical);
    }

    #[test]
    fn io_pressure_with_a_busy_disk_strains() {
        let (s, cause) = score(&snap());
        assert_eq!(Level::from_score(s), Level::Strained);
        assert_eq!(cause, Cause::Io);
    }

    #[test]
    fn phantom_io_pressure_with_idle_disk_stays_calm() {
        let s = Snapshot { cpu_total: 4.0, temp_c: Some(61.0), mem_used_pct: 12.0, psi_io: 77.0, disk_busy: 0.3, ..Default::default() };
        assert_eq!(Level::from_score(score(&s).0), Level::Calm);
    }

    #[test]
    fn light_gpu_use_is_calm_heavy_use_is_critical() {
        assert_eq!(gpu_score(25.0), 0.0);
        assert!(Level::from_score(gpu_score(60.0)) >= Level::Busy);
        assert_eq!(Level::from_score(gpu_score(95.0)), Level::Critical);
    }

    #[test]
    fn warm_idle_cpu_is_calm() {
        assert_eq!(temp_score(67.0) < 25.0, true);
        assert_eq!(temp_score(90.0), 100.0);
    }

    #[test]
    fn rises_immediately_and_falls_after_hold() {
        let mut h = Hysteresis::new();
        let tick = Duration::from_secs(1);
        assert_eq!(h.update(45.0, tick), Level::Strained);
        // Just under the floor but inside the margin: stays.
        for _ in 0..10 {
            assert_eq!(h.update(37.0, tick), Level::Strained);
        }
        // Clearly below: drops one level after the hold time.
        for _ in 0..4 {
            assert_eq!(h.update(10.0, tick), Level::Strained);
        }
        assert_eq!(h.update(10.0, tick), Level::Busy);
        for _ in 0..4 {
            h.update(10.0, tick);
        }
        assert_eq!(h.update(10.0, tick), Level::Calm);
    }

    #[test]
    fn a_spike_resets_the_hold() {
        let mut h = Hysteresis::new();
        let tick = Duration::from_secs(1);
        h.update(45.0, tick);
        for _ in 0..4 {
            h.update(10.0, tick);
        }
        h.update(42.0, tick);
        for _ in 0..4 {
            assert_eq!(h.update(10.0, tick), Level::Strained);
        }
    }
}
