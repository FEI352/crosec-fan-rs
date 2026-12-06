use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CurvePoint {
    pub temp_c: f32,
    pub duty: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// "curve" | "auto" | "fixed"
    pub mode: String,
    /// Fixed fan duty percentage (0..=100) when mode == "fixed"
    pub fixed_duty: u8,
    /// Polling interval in milliseconds (direct kernel IOCTL, zero subprocesses)
    pub poll_interval_ms: u64,
    /// Hysteresis band in Celsius to prevent fan RPM hunting
    pub hysteresis_c: f32,
    /// Max duty change per tick when ramping down (smooth acoustic curve)
    pub max_step_down: u8,
    /// Immediate 100% override temperature if ANY valid sensor >= this threshold
    pub emergency_temp_c: f32,
    /// Re-assert duty periodically even if unchanged (seconds)
    pub keepalive_sec: u64,
    /// Sensor names to track (case-insensitive substring match); empty = max of all valid sensors
    pub sensors: Vec<String>,
    /// Piecewise-linear fan curve points sorted by temp_c
    pub curve: Vec<CurvePoint>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: "curve".into(),
            fixed_duty: 30,
            poll_interval_ms: 2000,
            hysteresis_c: 2.5,
            max_step_down: 5,
            emergency_temp_c: 88.0,
            keepalive_sec: 30,
            sensors: vec!["SOC".into()],
            curve: vec![
                CurvePoint { temp_c: 36.0, duty: 0 },
                CurvePoint { temp_c: 42.0, duty: 18 },
                CurvePoint { temp_c: 48.0, duty: 30 },
                CurvePoint { temp_c: 55.0, duty: 45 },
                CurvePoint { temp_c: 65.0, duty: 65 },
                CurvePoint { temp_c: 75.0, duty: 85 },
                CurvePoint { temp_c: 85.0, duty: 100 },
            ],
        }
    }
}

impl Config {
    pub fn default_path() -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(r"C:\ProgramData\crosec-fan\config.toml")
        }
        #[cfg(not(windows))]
        {
            PathBuf::from("/etc/crosec-fan/config.toml")
        }
    }

    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            let def = Self::default();
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(txt) = toml::to_string_pretty(&def) {
                let header = "# crosec-fan-rs configuration (auto hot-reloaded every tick)\n\
                              # mode: \"curve\" | \"auto\" (EC firmware auto) | \"fixed\"\n\
                              # sensors: e.g. [\"SOC\"] or [] for max across all valid EC sensors\n\n";
                let _ = fs::write(path, format!("{header}{txt}"));
            }
            return Ok(def);
        }
        let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let mut cfg: Config = toml::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))?;
        cfg.normalize();
        Ok(cfg)
    }

    pub fn normalize(&mut self) {
        self.fixed_duty = self.fixed_duty.min(100);
        self.poll_interval_ms = self.poll_interval_ms.clamp(500, 30_000);
        self.hysteresis_c = self.hysteresis_c.clamp(0.0, 15.0);
        self.max_step_down = self.max_step_down.clamp(1, 100);
        self.emergency_temp_c = self.emergency_temp_c.clamp(70.0, 105.0);
        self.keepalive_sec = self.keepalive_sec.clamp(5, 300);
        for pt in &mut self.curve {
            pt.duty = pt.duty.min(100);
        }
        self.curve.sort_by(|a, b| a.temp_c.total_cmp(&b.temp_c));
    }

    /// Piecewise-linear interpolation along the sorted curve.
    pub fn interpolate_duty(&self, temp_c: f32) -> u8 {
        if self.curve.is_empty() {
            return if temp_c >= 75.0 { 100 } else if temp_c >= 50.0 { 40 } else { 0 };
        }
        if temp_c <= self.curve[0].temp_c {
            return self.curve[0].duty;
        }
        let last = &self.curve[self.curve.len() - 1];
        if temp_c >= last.temp_c {
            return last.duty;
        }
        for pair in self.curve.windows(2) {
            let (p0, p1) = (&pair[0], &pair[1]);
            if temp_c >= p0.temp_c && temp_c <= p1.temp_c {
                let span = p1.temp_c - p0.temp_c;
                if span <= 0.001 {
                    return p1.duty;
                }
                let ratio = (temp_c - p0.temp_c) / span;
                let val = p0.duty as f32 + (p1.duty as f32 - p0.duty as f32) * ratio;
                return val.round().clamp(0.0, 100.0) as u8;
            }
        }
        last.duty
    }
}

#[derive(Debug, Default)]
pub struct FanControllerState {
    pub last_effective_temp: Option<f32>,
    pub last_applied_duty: Option<u8>,
}

impl FanControllerState {
    /// Compute next fan duty with upward immediacy, downward hysteresis,
    /// smooth downward step-limiting, and emergency thermal override.
    pub fn compute_next_duty(&mut self, cfg: &Config, target_temp_c: f32, max_any_temp_c: f32) -> Option<u8> {
        // Emergency safety override regardless of mode (except if hardware already >= emergency)
        if max_any_temp_c >= cfg.emergency_temp_c {
            self.last_effective_temp = Some(max_any_temp_c);
            self.last_applied_duty = Some(100);
            return Some(100);
        }

        match cfg.mode.to_ascii_lowercase().as_str() {
            "auto" => {
                self.last_applied_duty = None;
                self.last_effective_temp = Some(target_temp_c);
                None
            }
            "fixed" => {
                let d = cfg.fixed_duty.min(100);
                self.last_applied_duty = Some(d);
                self.last_effective_temp = Some(target_temp_c);
                Some(d)
            }
            _ => {
                // "curve" mode with asymmetric hysteresis:
                // - Rising temp applies immediately (responsive cooling)
                // - Falling temp requires dropping below (last_effective_temp - hysteresis_c)
                let eff_temp = match self.last_effective_temp {
                    None => target_temp_c,
                    Some(prev_t) => {
                        if target_temp_c >= prev_t {
                            target_temp_c
                        } else if prev_t - target_temp_c >= cfg.hysteresis_c {
                            target_temp_c
                        } else {
                            prev_t
                        }
                    }
                };
                self.last_effective_temp = Some(eff_temp);
                let raw_target = cfg.interpolate_duty(eff_temp);
                let smoothed = match self.last_applied_duty {
                    Some(prev_d) if raw_target < prev_d => {
                        let drop = prev_d - raw_target;
                        if drop > cfg.max_step_down {
                            prev_d - cfg.max_step_down
                        } else {
                            raw_target
                        }
                    }
                    _ => raw_target,
                };
                self.last_applied_duty = Some(smoothed);
                Some(smoothed)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_curve_interpolation() {
        let cfg = Config::default();
        assert_eq!(cfg.interpolate_duty(30.0), 0);
        assert_eq!(cfg.interpolate_duty(36.0), 0);
        assert_eq!(cfg.interpolate_duty(48.0), 30);
        assert_eq!(cfg.interpolate_duty(51.5), 38); // midpoint 48->55 (30->45)
        assert_eq!(cfg.interpolate_duty(85.0), 100);
        assert_eq!(cfg.interpolate_duty(95.0), 100);
    }

    #[test]
    fn test_hysteresis_and_emergency() {
        let cfg = Config::default();
        let mut st = FanControllerState::default();
        // Ramp up immediately
        assert_eq!(st.compute_next_duty(&cfg, 55.0, 55.0), Some(45));
        // Small drop within 2.5C hysteresis holds steady at 45%
        assert_eq!(st.compute_next_duty(&cfg, 53.0, 53.0), Some(45));
        // Larger drop beyond hysteresis steps down smoothly by max_step_down (5%)
        assert_eq!(st.compute_next_duty(&cfg, 48.0, 48.0), Some(40));
        // Emergency temperature overrides immediately to 100%
        assert_eq!(st.compute_next_duty(&cfg, 50.0, 88.0), Some(100));
    }
}
