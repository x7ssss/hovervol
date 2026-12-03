// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::RwLock;

static SHARED_CONFIG: RwLock<Option<Config>> = RwLock::new(None);

/// Retrieve a clone of the current in-memory configuration
pub fn get_config() -> Config {
    if let Ok(guard) = SHARED_CONFIG.read() {
        guard.clone().unwrap_or_default()
    } else {
        Config::default()
    }
}

/// Update the shared in-memory configuration dynamically
pub fn update_config(cfg: Config) {
    if let Ok(mut guard) = SHARED_CONFIG.write() {
        *guard = Some(cfg);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Modifier key to hold while scrolling: "Alt", "Ctrl", "Shift", "Mouse4", "Mouse5"
    #[serde(default = "default_trigger_key")]
    pub trigger_key: String,

    /// Volume step per scroll wheel notch (0.02 = 2%)
    #[serde(default = "default_step")]
    pub step: f32,

    /// Whether to display the on-screen volume pill HUD
    #[serde(default = "default_show_osd")]
    pub show_osd: bool,

    /// Duration in milliseconds before the OSD HUD fades out
    #[cfg_attr(not(windows), allow(dead_code))]
    #[serde(default = "default_osd_duration_ms")]
    pub osd_duration_ms: u64,

    /// Enable UI Automation inspection to resolve Windows 11/10 taskbar icons
    #[cfg_attr(not(windows), allow(dead_code))]
    #[serde(default = "default_taskbar_icon_inspection")]
    pub taskbar_icon_inspection: bool,

    /// If no specific application audio session matched, fallback to system master volume
    #[serde(default = "default_fallback_to_master")]
    pub fallback_to_master: bool,

    /// Runtime diagnostic flag (enabled via `--debug` CLI argument)
    #[serde(skip)]
    pub debug_mode: bool,
}

fn default_trigger_key() -> String {
    "Alt".to_string()
}

fn default_step() -> f32 {
    0.02
}

fn default_show_osd() -> bool {
    true
}

fn default_osd_duration_ms() -> u64 {
    400
}

fn default_taskbar_icon_inspection() -> bool {
    true
}

fn default_fallback_to_master() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Self {
            trigger_key: default_trigger_key(),
            step: default_step(),
            show_osd: default_show_osd(),
            osd_duration_ms: default_osd_duration_ms(),
            taskbar_icon_inspection: default_taskbar_icon_inspection(),
            fallback_to_master: default_fallback_to_master(),
            debug_mode: false,
        }
    }
}

impl Config {
    /// Load config from `config.toml` in the same directory as the executable.
    /// If the file does not exist, a default file is created with explanatory comments.
    pub fn load(debug_mode: bool) -> Self {
        let config_path = Self::get_config_path();

        let mut config = if config_path.exists() {
            match fs::read_to_string(&config_path) {
                Ok(content) => match toml::from_str::<Config>(&content) {
                    Ok(mut cfg) => {
                        cfg.step = cfg.step.clamp(0.005, 0.25);
                        cfg
                    }
                    Err(e) => {
                        eprintln!(
                            "[hovervol] Warning: Failed to parse config.toml ({}), using defaults.",
                            e
                        );
                        Config::default()
                    }
                },
                Err(e) => {
                    eprintln!(
                        "[hovervol] Warning: Failed to read config.toml ({}), using defaults.",
                        e
                    );
                    Config::default()
                }
            }
        } else {
            // Write default config.toml
            let default_toml = r#"# hovervol configuration file
# Place this file in the same directory as hovervol.exe

# Modifier key to hold while scrolling.
# Supported options: "Alt", "Ctrl", "Shift", "Mouse4", "Mouse5"
trigger_key = "Alt"

# Volume step scalar per scroll wheel notch (0.02 = 2%)
step = 0.02

# Show modern on-screen display (OSD) volume HUD
show_osd = true

# Time in milliseconds before the OSD HUD auto-hides after scrolling stops
osd_duration_ms = 400

# Inspect Windows 10 & 11 taskbar icons using UI Automation
taskbar_icon_inspection = true

# Fallback to adjusting master system volume when hovering empty space or inactive apps
fallback_to_master = true
"#;
            if let Err(e) = fs::write(&config_path, default_toml) {
                eprintln!("[hovervol] Notice: Could not create default config.toml: {}", e);
            } else {
                println!(
                    "[hovervol] Generated default config file at: {}",
                    config_path.display()
                );
            }
            Config::default()
        };

        config.debug_mode = debug_mode;
        config
    }

    /// Save current configuration to `config.toml` adjacent to the executable
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn save(&self) -> std::io::Result<()> {
        let config_path = Self::get_config_path();
        let content = toml::to_string_pretty(self).unwrap_or_default();
        fs::write(&config_path, content)?;
        Ok(())
    }

    /// Locate the path for `config.toml` adjacent to the executable
    fn get_config_path() -> PathBuf {
        if let Ok(mut exe_path) = env::current_exe() {
            exe_path.pop();
            exe_path.push("config.toml");
            return exe_path;
        }
        PathBuf::from("config.toml")
    }
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn default_config_values_match_expected() {
        let cfg = Config::default();
        assert_eq!(cfg.trigger_key, "Alt");
        assert!((cfg.step - 0.02).abs() < f32::EPSILON);
        assert!(cfg.show_osd);
        assert_eq!(cfg.osd_duration_ms, 400);
        assert!(cfg.taskbar_icon_inspection);
        assert!(cfg.fallback_to_master);
        assert!(!cfg.debug_mode);
    }

    #[test]
    fn parses_partial_toml_with_defaults() {
        let cfg: Config = toml::from_str("trigger_key = \"Ctrl\"\n").unwrap();
        assert_eq!(cfg.trigger_key, "Ctrl");
        assert!((cfg.step - 0.02).abs() < f32::EPSILON);
        assert!(cfg.show_osd);
        assert_eq!(cfg.osd_duration_ms, 400);
    }
}
