// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

use std::env;
use std::sync::Mutex;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::hook;
use crate::settings;

pub const WM_APP_TRAY_NOTIFY: u32 = WM_USER + 102;

const IDM_SETTINGS: usize = 2000;
const IDM_RUN_ON_STARTUP: usize = 2001;
const IDM_PAUSE: usize = 2002;
const IDM_REPORT_ISSUE: usize = 2003;
const IDM_EXIT: usize = 2004;

static TRAY_MANAGER: Mutex<Option<TrayManager>> = Mutex::new(None);

pub struct TrayManager {
    hwnd: HWND,
    icon_active: HICON,
    icon_paused: HICON,
    trigger_key: String,
}

unsafe impl Send for TrayManager {}

/// Load the embedded application icon or stock speaker icon from Windows shell32.dll / sndvol.exe with native fallback
fn load_or_create_speaker_icon(paused: bool) -> HICON {
    if paused {
        if let Ok(icon) = create_speaker_icon(true) {
            return icon;
        }
    } else {
        // Tier 1: Try embedded high-DPI application icon (resource ID 1 set by winres)
        if let Ok(h_instance) = unsafe { GetModuleHandleW(None) } {
            let icon_id = PCWSTR(1 as *const u16);
            unsafe {
                // Exact small icon metrics for notification area (16x16, 20x20, 24x24, 32x32 depending on DPI)
                let sm_cx = GetSystemMetrics(SM_CXSMICON);
                let sm_cy = GetSystemMetrics(SM_CYSMICON);
                if let Ok(handle) = LoadImageW(
                    Some(h_instance.into()),
                    icon_id,
                    IMAGE_ICON,
                    sm_cx,
                    sm_cy,
                    LR_DEFAULTCOLOR | LR_SHARED,
                ) {
                    let hicon = HICON(handle.0);
                    if !hicon.is_invalid() && !hicon.0.is_null() {
                        return hicon;
                    }
                }

                // Standard LoadIconW fallback
                if let Ok(icon) = LoadIconW(Some(h_instance.into()), icon_id) {
                    if !icon.is_invalid() && !icon.0.is_null() {
                        return icon;
                    }
                }
            }
        }

        // Tier 2: Try stock speaker icon from shell32.dll (index 168)
        let mut hicon_small = HICON::default();
        unsafe {
            let count = ExtractIconExW(
                w!("shell32.dll"),
                168,
                None,
                Some(&mut hicon_small),
                1,
            );
            if count > 0 && !hicon_small.is_invalid() && !hicon_small.0.is_null() {
                return hicon_small;
            }

            // Tier 3: Try volume mixer icon from sndvol.exe (index 0)
            let count2 = ExtractIconExW(
                w!("sndvol.exe"),
                0,
                None,
                Some(&mut hicon_small),
                1,
            );
            if count2 > 0 && !hicon_small.is_invalid() && !hicon_small.0.is_null() {
                return hicon_small;
            }
        }

        // Tier 4: Sharp native 16x16 monochrome speaker icon
        if let Ok(icon) = create_speaker_icon(false) {
            return icon;
        }
    }

    // Tier 5: Fallback to system application icon
    unsafe { LoadIconW(None, IDI_APPLICATION).unwrap_or_default() }
}

/// Create native 16x16 monochrome speaker icon (or muted speaker with 'x' when paused)
fn create_speaker_icon(paused: bool) -> Result<HICON> {
    let mut and_mask = [0xFFu8; 32];
    let mut xor_mask = [0x00u8; 32];

    let pattern: [u16; 16] = if !paused {
        [
            0x0000,
            0x0000,
            0x0200,
            0x0620,
            0x0E10,
            0x3E08,
            0x3E44,
            0x3E24,
            0x3E24,
            0x3E44,
            0x3E08,
            0x0E10,
            0x0620,
            0x0200,
            0x0000,
            0x0000,
        ]
    } else {
        [
            0x0000,
            0x0000,
            0x0200,
            0x0600,
            0x0E00,
            0x3E00,
            0x3E44,
            0x3E28,
            0x3E10,
            0x3E28,
            0x3E44,
            0x0E00,
            0x0600,
            0x0200,
            0x0000,
            0x0000,
        ]
    };

    for row in 0..16 {
        let val = pattern[row];
        let and_val = !val;
        let xor_val = val;

        and_mask[row * 2] = (and_val >> 8) as u8;
        and_mask[row * 2 + 1] = (and_val & 0xFF) as u8;

        xor_mask[row * 2] = (xor_val >> 8) as u8;
        xor_mask[row * 2 + 1] = (xor_val & 0xFF) as u8;
    }

    unsafe {
        CreateIcon(
            None,
            16,
            16,
            1,
            1,
            and_mask.as_ptr(),
            xor_mask.as_ptr(),
        )
    }
}

impl TrayManager {
    fn new(hwnd: HWND, trigger_key: &str) -> Result<Self> {
        let icon_active = load_or_create_speaker_icon(false);
        let icon_paused = load_or_create_speaker_icon(true);

        let tray = TrayManager {
            hwnd,
            icon_active,
            icon_paused,
            trigger_key: trigger_key.to_string(),
        };

        tray.register_icon(false)?;
        Ok(tray)
    }

    fn register_icon(&self, is_paused: bool) -> Result<()> {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY_NOTIFY,
            hIcon: if is_paused {
                self.icon_paused
            } else {
                self.icon_active
            },
            ..Default::default()
        };

        let tip_text = if is_paused {
            format!(
                "hovervol (Paused) - Hold {} + Scroll to adjust volume",
                self.trigger_key
            )
        } else {
            format!(
                "hovervol - Hold {} + Scroll to adjust volume",
                self.trigger_key
            )
        };

        let tip_wide: Vec<u16> = tip_text.encode_utf16().collect();
        let len = tip_wide.len().min(nid.szTip.len() - 1);
        nid.szTip[..len].copy_from_slice(&tip_wide[..len]);
        nid.szTip[len] = 0;

        unsafe {
            let res = Shell_NotifyIconW(NIM_ADD, &nid);
            if !res.as_bool() {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            }
        }
        Ok(())
    }

    pub fn update_icon(&self, is_paused: bool) {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_TIP,
            hIcon: if is_paused {
                self.icon_paused
            } else {
                self.icon_active
            },
            ..Default::default()
        };

        let tip_text = if is_paused {
            format!(
                "hovervol (Paused) - Hold {} + Scroll to adjust volume",
                self.trigger_key
            )
        } else {
            format!(
                "hovervol - Hold {} + Scroll to adjust volume",
                self.trigger_key
            )
        };

        let tip_wide: Vec<u16> = tip_text.encode_utf16().collect();
        let len = tip_wide.len().min(nid.szTip.len() - 1);
        nid.szTip[..len].copy_from_slice(&tip_wide[..len]);
        nid.szTip[len] = 0;

        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn show_context_menu(&self) {
        unsafe {
            let menu = match CreatePopupMenu() {
                Ok(m) => m,
                Err(_) => return,
            };

            let is_autostart = is_autostart_enabled();
            let is_paused = hook::is_paused();

            let _ = AppendMenuW(
                menu,
                MF_STRING,
                IDM_SETTINGS,
                w!("Settings"),
            );

            let startup_flags = MF_STRING
                | if is_autostart {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
            let _ = AppendMenuW(
                menu,
                startup_flags,
                IDM_RUN_ON_STARTUP,
                w!("Run on Startup"),
            );

            let pause_flags = MF_STRING
                | if is_paused {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
            let _ = AppendMenuW(
                menu,
                pause_flags,
                IDM_PAUSE,
                w!("Pause hovervol"),
            );

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                IDM_REPORT_ISSUE,
                w!("Report Issue / GitHub"),
            );
            let _ = AppendMenuW(menu, MF_STRING, IDM_EXIT, w!("Exit"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);

            let ret = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                None,
                self.hwnd,
                None,
            );

            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);

            match ret.0 as usize {
                IDM_SETTINGS => {
                    settings::show_settings_window();
                }
                IDM_RUN_ON_STARTUP => {
                    let new_state = !is_autostart;
                    if let Err(e) = set_autostart(new_state) {
                        eprintln!("[hovervol] Failed to toggle autostart: {}", e);
                    } else {
                        println!("[hovervol] Run on Startup toggled to: {}", new_state);
                    }
                }
                IDM_PAUSE => {
                    let paused = hook::toggle_paused();
                    println!("[hovervol] Pause toggled: {}", paused);
                    self.update_icon(paused);
                }
                IDM_REPORT_ISSUE => {
                    let _ = ShellExecuteW(
                        None,
                        w!("open"),
                        w!("https://github.com/hovervol/hovervol/issues"),
                        None,
                        None,
                        SW_SHOWNORMAL,
                    );
                }
                IDM_EXIT => {
                    println!("[hovervol] Exit requested via tray context menu.");
                    let _ = PostMessageW(Some(self.hwnd), WM_QUIT, WPARAM(0), LPARAM(0));
                }
                _ => {}
            }
        }
    }
}

impl Drop for TrayManager {
    fn drop(&mut self) {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            let _ = DestroyIcon(self.icon_active);
            let _ = DestroyIcon(self.icon_paused);
        }
    }
}

/// Initialize the system tray icon
pub fn init_tray(hwnd: HWND, trigger_key: &str) -> Result<()> {
    let manager = TrayManager::new(hwnd, trigger_key)?;
    let mut guard = TRAY_MANAGER.lock().unwrap();
    *guard = Some(manager);
    Ok(())
}

/// Show the tray context menu
pub fn show_tray_menu() {
    if let Ok(guard) = TRAY_MANAGER.lock() {
        if let Some(ref tray) = *guard {
            tray.show_context_menu();
        }
    }
}

/// Update tray icon tooltip dynamically
pub fn update_tray_tooltip(trigger_key: &str) {
    if let Ok(mut guard) = TRAY_MANAGER.lock() {
        if let Some(ref mut tray) = *guard {
            tray.trigger_key = trigger_key.to_string();
            let is_paused = hook::is_paused();
            tray.update_icon(is_paused);
        }
    }
}

/// Remove tray icon and clean up
pub fn remove_tray() {
    let mut guard = TRAY_MANAGER.lock().unwrap();
    *guard = None;
}

/// Check if Windows autostart registry key exists in HKCU Run
pub fn is_autostart_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            None,
            KEY_READ,
            &mut hkey,
        );
        if status == ERROR_SUCCESS {
            let query_status = RegQueryValueExW(
                hkey,
                w!("hovervol"),
                None,
                None,
                None,
                None,
            );
            let _ = RegCloseKey(hkey);
            query_status == ERROR_SUCCESS
        } else {
            false
        }
    }
}

/// Enable or disable Windows autostart in HKCU Run registry key
pub fn set_autostart(enable: bool) -> Result<()> {
    unsafe {
        let mut hkey = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            None,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if status != ERROR_SUCCESS {
            return Err(Error::from_hresult(HRESULT::from_win32(status.0)));
        }

        if enable {
            let exe_path = env::current_exe()?;
            let path_str = format!("\"{}\"", exe_path.display());
            let wide: Vec<u16> = path_str.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            let set_res = RegSetValueExW(
                hkey,
                w!("hovervol"),
                None,
                REG_SZ,
                Some(bytes),
            );
            let _ = RegCloseKey(hkey);
            if set_res != ERROR_SUCCESS {
                return Err(Error::from_hresult(HRESULT::from_win32(set_res.0)));
            }
        } else {
            let del_res = RegDeleteValueW(hkey, w!("hovervol"));
            let _ = RegCloseKey(hkey);
            if del_res != ERROR_SUCCESS && del_res != ERROR_FILE_NOT_FOUND {
                return Err(Error::from_hresult(HRESULT::from_win32(del_res.0)));
            }
        }

        Ok(())
    }
}
