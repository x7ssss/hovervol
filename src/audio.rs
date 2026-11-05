// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

use std::path::Path;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::Config;
use crate::hook::ScrollEvent;

#[derive(Debug, Clone)]
pub struct VolumeUpdate {
    pub app_name: String,
    pub volume: f32,
}

pub struct AudioEngine {
    enumerator: IMMDeviceEnumerator,
    uia: Option<IUIAutomation>,
}

impl AudioEngine {
    /// Initialize COM and audio / UI automation interfaces
    pub fn new() -> Result<Self> {
        unsafe {
            // Initialize COM for this thread
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

            // Audio endpoint enumerator
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;

            // UI Automation for taskbar icon inspection
            let uia: Option<IUIAutomation> =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();

            Ok(AudioEngine { enumerator, uia })
        }
    }

    /// Process a scroll event with target resolution and latency tracking
    pub fn handle_scroll(
        &self,
        event: &ScrollEvent,
        config: &Config,
    ) -> Option<VolumeUpdate> {
        let pt = event.pt;
        let notches = event.delta_notches;
        let delta = notches * config.step;

        if config.debug_mode {
            println!(
                "\n[DEBUG] === Scroll Event: Cursor at ({}, {}) | Notches: {:+.2} ===",
                pt.x, pt.y, notches
            );
        }

        let result = unsafe {
            // Determine the window under the cursor
            let hwnd_under_point = WindowFromPoint(pt);
            if hwnd_under_point.is_invalid() || hwnd_under_point.0.is_null() {
                if config.debug_mode {
                    println!("[DEBUG] WindowFromPoint returned NULL or invalid HWND.");
                }
                if config.fallback_to_master {
                    if config.debug_mode {
                        println!("[DEBUG] Falling back to Master System Volume.");
                    }
                    self.adjust_master_volume(delta, config.debug_mode)
                } else {
                    None
                }
            } else {
                let class_name = get_window_class_name(hwnd_under_point);
                let root_hwnd = GetAncestor(hwnd_under_point, GA_ROOT);
                let root_class = if !root_hwnd.is_invalid() && !root_hwnd.0.is_null() {
                    get_window_class_name(root_hwnd)
                } else {
                    String::new()
                };

                let is_taskbar = class_name.eq_ignore_ascii_case("Shell_TrayWnd")
                    || class_name.eq_ignore_ascii_case("Shell_SecondaryTrayWnd")
                    || root_class.eq_ignore_ascii_case("Shell_TrayWnd")
                    || root_class.eq_ignore_ascii_case("Shell_SecondaryTrayWnd");

                if config.debug_mode {
                    println!(
                        "[DEBUG] Target HWND: {:?}, Class: \"{}\" | Root HWND: {:?}, Root Class: \"{}\"",
                        hwnd_under_point.0, class_name, root_hwnd.0, root_class
                    );
                }

                // --- Case A: Taskbar Hovered ---
                if is_taskbar && config.taskbar_icon_inspection {
                    if config.debug_mode {
                        println!("[DEBUG] Taskbar detected! Inspecting element via UI Automation...");
                    }

                    let mut matched_update = None;

                    if let Some(ref uia) = self.uia {
                        if let Ok(elem) = uia.ElementFromPoint(pt) {
                            if let Ok(bstr) = elem.CurrentName() {
                                let raw_name = bstr.to_string();
                                let clean_name = clean_taskbar_element_name(&raw_name);

                                if config.debug_mode {
                                    println!(
                                        "[DEBUG] UIA Element CurrentName: \"{}\" (Cleaned: \"{}\")",
                                        raw_name, clean_name
                                    );
                                }

                                if !clean_name.is_empty() && !is_system_taskbar_element(&clean_name) {
                                    matched_update = self.adjust_session_by_taskbar_name(
                                        &clean_name,
                                        delta,
                                        config.debug_mode,
                                    );
                                } else if config.debug_mode {
                                    println!(
                                        "[DEBUG] Element \"{}\" is a system shell element (clock/start/tray/empty).",
                                        clean_name
                                    );
                                }
                            }
                        }
                    }

                    if matched_update.is_some() {
                        matched_update
                    } else if config.fallback_to_master {
                        if config.debug_mode {
                            println!("[DEBUG] Taskbar icon had no active audio session. Falling back to Master Volume.");
                        }
                        self.adjust_master_volume(delta, config.debug_mode)
                    } else {
                        None
                    }
                } else {
                    // --- Case B: Normal Window Hovered ---
                    let target_hwnd = if !root_hwnd.is_invalid() && !root_hwnd.0.is_null() {
                        root_hwnd
                    } else {
                        hwnd_under_point
                    };

                    let mut pid = 0u32;
                    GetWindowThreadProcessId(target_hwnd, Some(&mut pid));

                    let target_exe = if pid != 0 {
                        get_process_name(pid)
                    } else {
                        String::new()
                    };

                    if config.debug_mode {
                        println!(
                            "[DEBUG] Resolved Application: PID = {}, Executable = \"{}\"",
                            pid, target_exe
                        );
                    }

                    let mut app_update = None;
                    if pid != 0 && !target_exe.eq_ignore_ascii_case("explorer.exe") {
                        app_update = self.adjust_session_by_process(
                            pid,
                            &target_exe,
                            delta,
                            config.debug_mode,
                        );
                    }

                    if app_update.is_some() {
                        app_update
                    } else if config.fallback_to_master {
                        if config.debug_mode {
                            println!("[DEBUG] No active audio session matched for window. Falling back to Master Volume.");
                        }
                        self.adjust_master_volume(delta, config.debug_mode)
                    } else {
                        None
                    }
                }
            }
        };

        if config.debug_mode {
            let latency_us = event.timestamp.elapsed().as_micros();
            let latency_ms = latency_us as f64 / 1000.0;
            if let Some(ref update) = result {
                println!(
                    "[DEBUG] Volume Adjusted: \"{}\" -> {:.0}%",
                    update.app_name,
                    update.volume * 100.0
                );
            }
            println!(
                "[DEBUG] End-to-end Latency: {} µs ({:.3} ms)",
                latency_us, latency_ms
            );
        }

        result
    }

    /// Adjust volume for WASAPI audio session(s) matching process PID or executable name
    unsafe fn adjust_session_by_process(
        &self,
        target_pid: u32,
        target_exe: &str,
        delta: f32,
        debug_mode: bool,
    ) -> Option<VolumeUpdate> {
        let default_device = self
            .enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()?;
        let session_manager: IAudioSessionManager2 =
            default_device.Activate(CLSCTX_ALL, None).ok()?;
        let session_enum = session_manager.GetSessionEnumerator().ok()?;
        let count = session_enum.GetCount().ok()?;

        let mut matched_app_name: Option<String> = None;
        let mut final_volume: f32 = 0.0;
        let mut matched_count = 0;

        for i in 0..count {
            if let Ok(session) = session_enum.GetSession(i) {
                if let Ok(session2) = session.cast::<IAudioSessionControl2>() {
                    let session_pid = session2.GetProcessId().unwrap_or(0);
                    let mut matches = session_pid == target_pid;

                    let mut session_exe = String::new();
                    if !matches && session_pid != 0 && !target_exe.is_empty() {
                        session_exe = get_process_name(session_pid);
                        // Case-insensitive match on executable name (handles multi-process Chrome/Spotify/Discord)
                        if session_exe.eq_ignore_ascii_case(target_exe) {
                            matches = true;
                        }
                    }

                    if matches {
                        if let Ok(vol) = session.cast::<ISimpleAudioVolume>() {
                            let current_vol = vol.GetMasterVolume().unwrap_or(0.5);

                            // Unmute if stepping volume up
                            if delta > 0.0 {
                                if let Ok(is_muted) = vol.GetMute() {
                                    if is_muted.as_bool() {
                                        let _ = vol.SetMute(false, core::ptr::null());
                                    }
                                }
                            }

                            let new_vol = (current_vol + delta).clamp(0.0, 1.0);
                            let _ = vol.SetMasterVolume(new_vol, core::ptr::null());

                            final_volume = new_vol;
                            matched_count += 1;

                            if matched_app_name.is_none() {
                                let friendly_exe = if !target_exe.is_empty() {
                                    target_exe
                                } else if !session_exe.is_empty() {
                                    &session_exe
                                } else {
                                    "Application"
                                };
                                matched_app_name = Some(format_friendly_app_name(friendly_exe));
                            }
                        }
                    }
                }
            }
        }

        if matched_count > 0 {
            if debug_mode {
                println!(
                    "[DEBUG] Matched {} WASAPI audio session(s) for PID {} (\"{}\")",
                    matched_count, target_pid, target_exe
                );
            }
            Some(VolumeUpdate {
                app_name: matched_app_name.unwrap_or_else(|| "Application".into()),
                volume: final_volume,
            })
        } else {
            None
        }
    }

    /// Adjust volume for WASAPI audio session matching a taskbar app button name
    unsafe fn adjust_session_by_taskbar_name(
        &self,
        taskbar_name: &str,
        delta: f32,
        debug_mode: bool,
    ) -> Option<VolumeUpdate> {
        let default_device = self
            .enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()?;
        let session_manager: IAudioSessionManager2 =
            default_device.Activate(CLSCTX_ALL, None).ok()?;
        let session_enum = session_manager.GetSessionEnumerator().ok()?;
        let count = session_enum.GetCount().ok()?;

        let taskbar_lower = taskbar_name.to_lowercase();
        let mut matched_app_name: Option<String> = None;
        let mut final_volume: f32 = 0.0;
        let mut matched_count = 0;

        for i in 0..count {
            if let Ok(session) = session_enum.GetSession(i) {
                if let Ok(session2) = session.cast::<IAudioSessionControl2>() {
                    let session_pid = session2.GetProcessId().unwrap_or(0);
                    let session_exe = if session_pid != 0 {
                        get_process_name(session_pid)
                    } else {
                        String::new()
                    };

                    let exe_stem = Path::new(&session_exe)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_lowercase();

                    let mut is_match = false;
                    if !exe_stem.is_empty() {
                        if taskbar_lower == exe_stem
                            || taskbar_lower.contains(&exe_stem)
                            || exe_stem.contains(&taskbar_lower)
                        {
                            is_match = true;
                        }
                    }

                    // Also check display name
                    if !is_match {
                        if let Ok(disp_name) = session.GetDisplayName() {
                            if let Ok(s) = disp_name.to_string() {
                                if !s.is_empty() && taskbar_lower.contains(&s.to_lowercase()) {
                                    is_match = true;
                                }
                            }
                        }
                    }

                    if is_match {
                        if let Ok(vol) = session.cast::<ISimpleAudioVolume>() {
                            let current_vol = vol.GetMasterVolume().unwrap_or(0.5);

                            if delta > 0.0 {
                                if let Ok(is_muted) = vol.GetMute() {
                                    if is_muted.as_bool() {
                                        let _ = vol.SetMute(false, core::ptr::null());
                                    }
                                }
                            }

                            let new_vol = (current_vol + delta).clamp(0.0, 1.0);
                            let _ = vol.SetMasterVolume(new_vol, core::ptr::null());

                            final_volume = new_vol;
                            matched_count += 1;

                            if matched_app_name.is_none() {
                                matched_app_name = Some(format_friendly_app_name(if !session_exe.is_empty() {
                                    &session_exe
                                } else {
                                    taskbar_name
                                }));
                            }
                        }
                    }
                }
            }
        }

        if matched_count > 0 {
            if debug_mode {
                println!(
                    "[DEBUG] Taskbar inspection SUCCESS: Matched {} session(s) for taskbar item \"{}\"",
                    matched_count, taskbar_name
                );
            }
            Some(VolumeUpdate {
                app_name: matched_app_name.unwrap_or_else(|| taskbar_name.to_string()),
                volume: final_volume,
            })
        } else {
            if debug_mode {
                println!(
                    "[DEBUG] Taskbar inspection: No active audio sessions matched \"{}\"",
                    taskbar_name
                );
            }
            None
        }
    }

    /// Adjust system master endpoint volume
    unsafe fn adjust_master_volume(&self, delta: f32, debug_mode: bool) -> Option<VolumeUpdate> {
        let default_device = self
            .enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()?;
        let endpoint_vol: IAudioEndpointVolume = default_device.Activate(CLSCTX_ALL, None).ok()?;

        let current_vol = endpoint_vol.GetMasterVolumeLevelScalar().unwrap_or(0.5);

        if delta > 0.0 {
            if let Ok(is_muted) = endpoint_vol.GetMute() {
                if is_muted.as_bool() {
                    let _ = endpoint_vol.SetMute(false, core::ptr::null());
                }
            }
        }

        let new_vol = (current_vol + delta).clamp(0.0, 1.0);
        let _ = endpoint_vol.SetMasterVolumeLevelScalar(new_vol, core::ptr::null());

        if debug_mode {
            println!(
                "[DEBUG] Adjusted System Master Endpoint Volume: {:.0}% -> {:.0}%",
                current_vol * 100.0,
                new_vol * 100.0
            );
        }

        Some(VolumeUpdate {
            app_name: "Master Volume".into(),
            volume: new_vol,
        })
    }
}

/// Query process image filename by PID
fn get_process_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            if !handle.is_invalid() && !handle.0.is_null() {
                let mut buf = [0u16; 1024];
                let mut len = buf.len() as u32;
                let res = QueryFullProcessImageNameW(
                    handle,
                    PROCESS_NAME_FORMAT(0),
                    PWSTR(buf.as_mut_ptr()),
                    &mut len,
                );
                let _ = CloseHandle(handle);

                if res.is_ok() && len > 0 {
                    let path = String::from_utf16_lossy(&buf[..len as usize]);
                    if let Some(file_name) = Path::new(&path).file_name().and_then(|s| s.to_str()) {
                        return file_name.to_string();
                    }
                }
            }
        }
    }
    String::new()
}

/// Retrieve the window class name
fn get_window_class_name(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 256];
        let len = GetClassNameW(hwnd, &mut buf);
        if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

/// Clean up Windows 10 & 11 taskbar button names
fn clean_taskbar_element_name(raw: &str) -> String {
    let mut s = raw.trim();

    // Remove common suffixes like " - 1 running window", " - 2 running windows"
    if let Some(idx) = s.find(" - ") {
        let suffix = &s[idx + 3..];
        if suffix.contains("running window") {
            s = &s[..idx];
        }
    }

    s.trim().to_string()
}

/// Check if taskbar element is a standard Windows shell component (not an app)
fn is_system_taskbar_element(name: &str) -> bool {
    let lower = name.to_lowercase();
    matches!(
        lower.as_str(),
        "" | "taskbar"
            | "start"
            | "start button"
            | "search"
            | "type here to search"
            | "task view"
            | "widgets"
            | "copilot"
            | "system clock"
            | "notification chevron"
            | "quick settings"
            | "action center"
            | "system tray"
            | "show desktop"
    )
}

/// Format executable filename into a clean, human-readable application name
fn format_friendly_app_name(name: &str) -> String {
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name);

    match stem.to_lowercase().as_str() {
        "chrome" => "Google Chrome".into(),
        "msedge" => "Microsoft Edge".into(),
        "firefox" => "Firefox".into(),
        "brave" => "Brave Browser".into(),
        "opera" => "Opera".into(),
        "spotify" => "Spotify".into(),
        "discord" => "Discord".into(),
        "code" => "Visual Studio Code".into(),
        "vlc" => "VLC Media Player".into(),
        "steam" => "Steam".into(),
        "telegram" => "Telegram".into(),
        "slack" => "Slack".into(),
        _ => {
            // Capitalize first letter of stem
            let mut chars = stem.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => stem.to_string(),
            }
        }
    }
}
