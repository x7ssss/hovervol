// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

use std::error::Error;
use std::time::Instant;

/// Shared result type across platform backends.
pub type AppResult<T> = std::result::Result<T, Box<dyn Error>>;

/// Supported trigger key names displayed in configuration and settings UI.
#[cfg_attr(not(windows), allow(dead_code))]
pub const TRIGGER_KEYS: [&str; 5] = ["Alt", "Ctrl", "Shift", "Mouse4", "Mouse5"];

/// Platform-independent trigger modifier key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerKey {
    Alt,
    Ctrl,
    Shift,
    Mouse4,
    Mouse5,
}

impl TriggerKey {
    /// Parse a configured trigger key string into a normalized `TriggerKey`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let normalized = raw.trim().to_lowercase();
        match normalized.as_str() {
            "alt" | "menu" => Ok(Self::Alt),
            "ctrl" | "control" => Ok(Self::Ctrl),
            "shift" => Ok(Self::Shift),
            "mouse4" | "xbutton1" => Ok(Self::Mouse4),
            "mouse5" | "xbutton2" => Ok(Self::Mouse5),
            _ => Err(normalized),
        }
    }
}

/// Screen-space cursor coordinates in pixels.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// Mouse wheel scroll event captured by the active platform hook.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
pub struct ScrollEvent {
    pub pt: Point,
    pub delta_notches: f32,
    pub timestamp: Instant,
}

/// Resulting application/system volume state sent to the OSD.
#[derive(Debug, Clone)]
pub struct VolumeUpdate {
    pub app_name: String,
    pub volume: f32,
}

#[cfg(test)]
mod tests {
    use super::TriggerKey;

    #[test]
    fn parses_trigger_key_aliases() {
        assert_eq!(TriggerKey::parse("Alt"), Ok(TriggerKey::Alt));
        assert_eq!(TriggerKey::parse(" menu "), Ok(TriggerKey::Alt));
        assert_eq!(TriggerKey::parse("Ctrl"), Ok(TriggerKey::Ctrl));
        assert_eq!(TriggerKey::parse("CONTROL"), Ok(TriggerKey::Ctrl));
        assert_eq!(TriggerKey::parse("Shift"), Ok(TriggerKey::Shift));
        assert_eq!(TriggerKey::parse("Mouse4"), Ok(TriggerKey::Mouse4));
        assert_eq!(TriggerKey::parse("xbutton1"), Ok(TriggerKey::Mouse4));
        assert_eq!(TriggerKey::parse("Mouse5"), Ok(TriggerKey::Mouse5));
        assert_eq!(TriggerKey::parse("xbutton2"), Ok(TriggerKey::Mouse5));
        assert_eq!(TriggerKey::parse("Unknown"), Err("unknown".to_string()));
    }
}
