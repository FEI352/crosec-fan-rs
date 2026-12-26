use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CurvePoint {
    pub temp_c: f32,
    pub duty: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FanProfile {
    pub name: String,
    pub curve: Vec<CurvePoint>,
}

impl FanProfile {
    pub fn defaults() -> Vec<Self> {
        vec![
            FanProfile {
                name: "Balanced".into(),
                curve: vec![
                    CurvePoint { temp_c: 36.0, duty: 0 },
                    CurvePoint { temp_c: 42.0, duty: 18 },
                    CurvePoint { temp_c: 48.0, duty: 30 },
                    CurvePoint { temp_c: 55.0, duty: 45 },
                    CurvePoint { temp_c: 65.0, duty: 65 },
                    CurvePoint { temp_c: 75.0, duty: 85 },
                    CurvePoint { temp_c: 85.0, duty: 100 },
                ],
            },
            FanProfile {
                name: "Silent".into(),
                curve: vec![
                    CurvePoint { temp_c: 44.0, duty: 0 },
                    CurvePoint { temp_c: 52.0, duty: 15 },
                    CurvePoint { temp_c: 60.0, duty: 28 },
                    CurvePoint { temp_c: 70.0, duty: 48 },
                    CurvePoint { temp_c: 80.0, duty: 75 },
                    CurvePoint { temp_c: 88.0, duty: 100 },
                ],
            },
            FanProfile {
                name: "Performance".into(),
                curve: vec![
                    CurvePoint { temp_c: 35.0, duty: 25 },
                    CurvePoint { temp_c: 45.0, duty: 45 },
                    CurvePoint { temp_c: 55.0, duty: 65 },
                    CurvePoint { temp_c: 65.0, duty: 85 },
                    CurvePoint { temp_c: 75.0, duty: 100 },
                ],
            },
        ]
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// UI language: "zh" | "en"
    pub language: String,
    /// UI theme: "system" | "dark" | "light"
    pub theme: String,
    /// UI font preset: "zhisong" | "wenkai" | "stfangsong" | "system"
    pub font: String,
    /// "curve" | "auto" | "fixed" | "off" | "max"
    pub mode: String,
    /// Active profile name when mode == "curve"
    pub active_profile: String,
    /// Fixed fan duty percentage (0..=100) when mode == "fixed"
    pub fixed_duty: u8,
    /// Polling interval in milliseconds
    pub poll_interval_ms: u64,
    /// Hysteresis band in Celsius
    pub hysteresis_c: f32,
    /// Max duty drop per tick
    pub max_step_down: u8,
    /// Immediate 100% override temperature
    pub emergency_temp_c: f32,
    /// Keepalive write interval in seconds
    pub keepalive_sec: u64,
    /// Tracked EC sensor names
    pub sensors: Vec<String>,
    /// Active piecewise-linear fan curve
    pub curve: Vec<CurvePoint>,
    /// Saved named profiles
    pub profiles: Vec<FanProfile>,
    /// Persistent keyboard backlight percentage (0..=100) enforced by CrosEcFan when locked
    pub keyboard_backlight: Option<u8>,
    /// Continuously re-assert `keyboard_backlight` across idle/sleep/resume & crosecservice overrides
    pub keyboard_backlight_lock: bool,
    /// Auto-dim keyboard backlight after N seconds of user inactivity (0 = disabled; presets: 0, 15, 30, 60)
    pub keyboard_backlight_idle_sec: u32,
    /// Auto-heal Chrome EC 150mA USB-C PD input-current collapse & EC_PROCHOT_IN_L hardware throttle
    pub prochot_guard_enabled: bool,
    /// Input current threshold (mA) below which PROCHOT guard triggers when AC + PD >= 1500mA
    pub prochot_min_input_ma: u32,
    /// Target safe input current limit (mA) written on heal (clamped below negotiated PD max)
    pub prochot_restore_ma: u32,
    /// Master switch for the GUI idle auto-exit feature.
    pub gui_idle_exit_enabled: bool,
    /// Auto-exit the GUI process when its window is unfocused/hidden for this many seconds
    /// (0 = disabled). The thin tray process keeps running.
    pub gui_idle_timeout_secs: u64,
    /// Persisted UI scale (0.9 / 1.0 / 1.15 / 1.25 / 1.5)
    pub ui_scale: f32,
    /// Close button hides the window to the tray instead of quitting
    pub minimize_to_tray: bool,
    /// Append a memory sample line every 30 s to <config dir>/logs/mem.log
    pub mem_log_enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        let profiles = FanProfile::defaults();
        let curve = profiles[0].curve.clone();
        Self {
            language: "zh".into(),
            theme: "system".into(),
            font: "stfangsong".into(),
            mode: "curve".into(),
            active_profile: "Balanced".into(),
            fixed_duty: 30,
            poll_interval_ms: 2000,
            hysteresis_c: 2.5,
            max_step_down: 5,
            emergency_temp_c: 88.0,
            keepalive_sec: 30,
            sensors: vec!["SOC".into()],
            curve,
            profiles,
            keyboard_backlight: None,
            keyboard_backlight_lock: true,
            keyboard_backlight_idle_sec: 0,
            prochot_guard_enabled: true,
            prochot_min_input_ma: 1000,
            prochot_restore_ma: 2850,
            gui_idle_exit_enabled: true,
            gui_idle_timeout_secs: 60,
            ui_scale: 1.0,
            minimize_to_tray: true,
            mem_log_enabled: true,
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

    pub fn data_dir() -> PathBuf {
        Self::default_path()
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            let def = Self::default();
            let _ = def.save(path);
            return Ok(def);
        }
        let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let mut cfg: Config = toml::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))?;
        cfg.normalize();
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut cloned = self.clone();
        cloned.normalize();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let txt = toml::to_string_pretty(&cloned).map_err(|e| format!("serialize config: {e}"))?;
        let header = "# crosec-fan-rs configuration (auto hot-reloaded by CrosEcFan service)\n\
                      # language: \"zh\" | \"en\"\n\
                      # mode: \"curve\" | \"auto\" | \"fixed\" | \"off\" | \"max\"\n\n";
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, format!("{header}{txt}")).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))
    }

    pub fn normalize(&mut self) {
        if self.language != "en" {
            self.language = "zh".into();
        }
        if !matches!(self.theme.as_str(), "system" | "dark" | "light") {
            self.theme = "system".into();
        }
        if !matches!(self.font.as_str(), "zhisong" | "wenkai" | "stfangsong" | "system") {
            self.font = "stfangsong".into();
        }
        self.fixed_duty = self.fixed_duty.min(100);
        self.poll_interval_ms = self.poll_interval_ms.clamp(500, 30_000);
        self.hysteresis_c = self.hysteresis_c.clamp(0.0, 15.0);
        self.max_step_down = self.max_step_down.clamp(1, 100);
        self.gui_idle_timeout_secs = self.gui_idle_timeout_secs.min(3600);
        self.ui_scale = self.ui_scale.clamp(0.8, 2.0);
        self.emergency_temp_c = self.emergency_temp_c.clamp(70.0, 105.0);
        self.keepalive_sec = self.keepalive_sec.clamp(5, 300);
        if let Some(ref mut kb) = self.keyboard_backlight {
            *kb = (*kb).min(100);
        }
        self.keyboard_backlight_idle_sec = self.keyboard_backlight_idle_sec.min(3600);
        if self.profiles.is_empty() {
            self.profiles = FanProfile::defaults();
        }
        for prof in &mut self.profiles {
            for pt in &mut prof.curve {
                pt.temp_c = pt.temp_c.clamp(20.0, 100.0);
                pt.duty = pt.duty.min(100);
            }
            prof.curve.sort_by(|a, b| a.temp_c.total_cmp(&b.temp_c));
        }
        for pt in &mut self.curve {
            pt.temp_c = pt.temp_c.clamp(20.0, 100.0);
            pt.duty = pt.duty.min(100);
        }
        self.curve.sort_by(|a, b| a.temp_c.total_cmp(&b.temp_c));
        if self.curve.is_empty() {
            self.curve = self.profiles[0].curve.clone();
        }
    }

    pub fn select_profile(&mut self, name: &str) -> bool {
        if let Some(p) = self.profiles.iter().find(|p| p.name == name) {
            self.active_profile = p.name.clone();
            self.curve = p.curve.clone();
            true
        } else {
            false
        }
    }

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
    pub fn compute_next_duty(&mut self, cfg: &Config, target_temp_c: f32, max_any_temp_c: f32) -> Option<u8> {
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
            "off" => {
                self.last_applied_duty = Some(0);
                self.last_effective_temp = Some(target_temp_c);
                Some(0)
            }
            "max" => {
                self.last_applied_duty = Some(100);
                self.last_effective_temp = Some(target_temp_c);
                Some(100)
            }
            "fixed" => {
                let d = cfg.fixed_duty.min(100);
                self.last_applied_duty = Some(d);
                self.last_effective_temp = Some(target_temp_c);
                Some(d)
            }
            _ => {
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
        assert_eq!(cfg.interpolate_duty(51.5), 38);
        assert_eq!(cfg.interpolate_duty(85.0), 100);
        assert_eq!(cfg.interpolate_duty(95.0), 100);
    }

    #[test]
    fn test_hysteresis_and_modes() {
        let mut cfg = Config::default();
        let mut st = FanControllerState::default();
        assert_eq!(st.compute_next_duty(&cfg, 55.0, 55.0), Some(45));
        assert_eq!(st.compute_next_duty(&cfg, 53.0, 53.0), Some(45));
        assert_eq!(st.compute_next_duty(&cfg, 48.0, 48.0), Some(40));
        assert_eq!(st.compute_next_duty(&cfg, 50.0, 88.0), Some(100));
        cfg.mode = "off".into();
        assert_eq!(st.compute_next_duty(&cfg, 50.0, 50.0), Some(0));
        cfg.mode = "max".into();
        assert_eq!(st.compute_next_duty(&cfg, 50.0, 50.0), Some(100));
        cfg.mode = "auto".into();
        assert_eq!(st.compute_next_duty(&cfg, 50.0, 50.0), None);
    }

    #[test]
    fn test_kb_idle_dim_config_default_and_normalize() {
        let legacy: Config = toml::from_str("mode = \"curve\"\n").unwrap();
        assert_eq!(legacy.keyboard_backlight_idle_sec, 0);
        assert!(legacy.keyboard_backlight_lock);

        let mut cfg = Config::default();
        cfg.keyboard_backlight = Some(150);
        cfg.keyboard_backlight_idle_sec = 9999;
        cfg.normalize();
        assert_eq!(cfg.keyboard_backlight, Some(100));
        assert_eq!(cfg.keyboard_backlight_idle_sec, 3600);
    }
}
