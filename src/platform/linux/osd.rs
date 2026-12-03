// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

use zbus::blocking::Connection;

use crate::types::VolumeUpdate;

const OSD_SERVICE: &str = "org.kde.plasmashell";
const OSD_PATH: &str = "/org/kde/osdService";
const OSD_IFACE: &str = "org.kde.osdService";

/// Select KDE Plasma icon name matching the current volume level.
pub fn osd_icon_for_volume(volume: f32) -> &'static str {
    let pct = (volume.clamp(0.0, 1.0) * 100.0).round() as i32;
    if pct <= 0 {
        "audio-volume-muted"
    } else if pct <= 33 {
        "audio-volume-low"
    } else if pct <= 66 {
        "audio-volume-medium"
    } else {
        "audio-volume-high"
    }
}

/// Display the native KDE Plasma volume OSD via `org.kde.osdService.showText`.
pub fn show_osd(conn: &Connection, update: &VolumeUpdate, debug_mode: bool) {
    let pct = (update.volume.clamp(0.0, 1.0) * 100.0).round() as i32;
    let icon = osd_icon_for_volume(update.volume);
    let text = format!("{}: {}%", update.app_name, pct);

    if let Err(e) = conn.call_method(
        Some(OSD_SERVICE),
        OSD_PATH,
        Some(OSD_IFACE),
        "showText",
        &(icon, text),
    ) {
        if debug_mode {
            println!("[DEBUG] Notice: KDE OSD showText failed: {}", e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::osd_icon_for_volume;

    #[test]
    fn picks_expected_kde_volume_icons() {
        assert_eq!(osd_icon_for_volume(0.0), "audio-volume-muted");
        assert_eq!(osd_icon_for_volume(0.01), "audio-volume-low");
        assert_eq!(osd_icon_for_volume(0.33), "audio-volume-low");
        assert_eq!(osd_icon_for_volume(0.34), "audio-volume-medium");
        assert_eq!(osd_icon_for_volume(0.66), "audio-volume-medium");
        assert_eq!(osd_icon_for_volume(0.67), "audio-volume-high");
        assert_eq!(osd_icon_for_volume(1.0), "audio-volume-high");
    }
}
