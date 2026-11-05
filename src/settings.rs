// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::hook;
use crate::tray;

const IDC_COMBO_TRIGGER: usize = 3001;
const IDC_TRACKBAR_STEP: usize = 3002;
const IDC_LABEL_PCT: usize = 3003;
const IDC_CHK_STARTUP: usize = 3004;
const IDC_CHK_OSD: usize = 3005;
const IDC_CHK_TASKBAR: usize = 3006;
const IDC_CHK_FALLBACK: usize = 3007;
const IDC_BTN_SAVE: usize = 3008;
const IDC_BTN_CANCEL: usize = 3009;

const TBM_GETPOS: u32 = WM_USER;

const TRIGGER_KEYS: [&str; 5] = ["Alt", "Ctrl", "Shift", "Mouse4", "Mouse5"];

#[inline(always)]
const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

static SETTINGS_HWND: AtomicIsize = AtomicIsize::new(0);

struct SettingsState {
    hwnd: HWND,
    h_combo_trigger: HWND,
    h_trackbar_step: HWND,
    h_label_pct: HWND,
    h_chk_startup: HWND,
    h_chk_osd: HWND,
    h_chk_taskbar: HWND,
    h_chk_fallback: HWND,
    font_normal: HFONT,
    font_bold: HFONT,
    dark_brush: HBRUSH,
    current_step_pct: i32,
    last_displayed_pct: i32,
}

/// Window procedure for native Win32 Settings dialog.
/// Runs lock-free on the main UI thread via GWLP_USERDATA to prevent re-entrant deadlocks.
unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !ptr.is_null() {
                let state = &*ptr;
                let hdc = HDC(wparam.0 as *mut _);
                SetTextColor(hdc, rgb(245, 245, 245));
                SetBkColor(hdc, rgb(32, 32, 32));
                SetBkMode(hdc, TRANSPARENT);
                return LRESULT(state.dark_brush.0 as isize);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_HSCROLL => {
            // Lightweight, non-blocking trackbar scroll handling:
            // 1. Read notification code & trackbar handle.
            // 2. Query position via TBM_GETPOS.
            // 3. Update internal state and static label text only when changed.
            // 4. Never call TBM_SETPOS, never write to config, never invoke audio/registry here.
            let _scroll_code = (wparam.0 & 0xFFFF) as u16;
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !ptr.is_null() {
                let state = &mut *ptr;
                let trackbar_hwnd = if lparam.0 != 0 {
                    HWND(lparam.0 as *mut _)
                } else {
                    state.h_trackbar_step
                };

                let pos = SendMessageW(
                    trackbar_hwnd,
                    TBM_GETPOS,
                    Some(WPARAM(0)),
                    Some(LPARAM(0)),
                )
                .0 as i32;

                let clamped = pos.clamp(1, 10);
                state.current_step_pct = clamped;

                if clamped != state.last_displayed_pct {
                    state.last_displayed_pct = clamped;
                    let text = format!("{}%", clamped);
                    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                    let _ = SetWindowTextW(state.h_label_pct, PCWSTR(wide.as_ptr()));
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            match id {
                IDC_BTN_SAVE => {
                    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
                    if !ptr.is_null() {
                        save_settings_from_gui(&*ptr);
                    }
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                IDC_BTN_CANCEL => {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // Hide window on 'X' button, DO NOT destroy, keep audio hook alive!
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_DESTROY => {
            // Cleanup state and GDI handles
            let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut SettingsState;
            if !ptr.is_null() {
                let state = Box::from_raw(ptr);
                let _ = DeleteObject(state.dark_brush.into());
                let _ = DeleteObject(state.font_normal.into());
                let _ = DeleteObject(state.font_bold.into());
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Save GUI values into Config, update in-memory state, disk, hook, and registry strictly on Save & Apply
fn save_settings_from_gui(state: &SettingsState) {
    unsafe {
        // 1. Trigger key
        let sel_idx = SendMessageW(
            state.h_combo_trigger,
            CB_GETCURSEL,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        )
        .0 as usize;
        let trigger_key = if sel_idx < TRIGGER_KEYS.len() {
            TRIGGER_KEYS[sel_idx].to_string()
        } else {
            "Alt".to_string()
        };

        // 2. Step size from in-memory state or trackbar
        let pos = SendMessageW(
            state.h_trackbar_step,
            TBM_GETPOS,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        )
        .0 as f32;
        let step = (pos / 100.0).clamp(0.01, 0.10);

        // 3. Checkboxes
        let is_startup = SendMessageW(
            state.h_chk_startup,
            BM_GETCHECK,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        )
        .0 as u32
            == BST_CHECKED.0;
        let show_osd = SendMessageW(
            state.h_chk_osd,
            BM_GETCHECK,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        )
        .0 as u32
            == BST_CHECKED.0;
        let taskbar_inspect = SendMessageW(
            state.h_chk_taskbar,
            BM_GETCHECK,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        )
        .0 as u32
            == BST_CHECKED.0;
        let fallback_master = SendMessageW(
            state.h_chk_fallback,
            BM_GETCHECK,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        )
        .0 as u32
            == BST_CHECKED.0;

        // Update configuration
        let mut cfg = crate::get_config();
        cfg.trigger_key = trigger_key.clone();
        cfg.step = step;
        cfg.show_osd = show_osd;
        cfg.taskbar_icon_inspection = taskbar_inspect;
        cfg.fallback_to_master = fallback_master;

        // Save to config.toml strictly on Save & Apply
        if let Err(e) = cfg.save() {
            eprintln!("[hovervol] Notice: Could not save config.toml: {}", e);
        } else {
            println!("[hovervol] Settings saved to config.toml.");
        }

        // Update registry autostart
        let _ = tray::set_autostart(is_startup);

        // Update in-memory hook trigger key immediately
        hook::set_trigger_vk(cfg.trigger_vk());

        // Update tray tooltip
        tray::update_tray_tooltip(&trigger_key);

        // Update global shared config for worker thread
        crate::update_config(cfg);

        println!("[hovervol] In-memory configuration updated live without restart.");
    }
}

/// Initialize the native Win32 Settings dialog window
pub fn init_settings_window() -> Result<HWND> {
    unsafe {
        let icce = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES | ICC_STANDARD_CLASSES,
        };
        let _ = InitCommonControlsEx(&icce);

        let instance = GetModuleHandleW(None)?;
        let class_name = w!("HovervolSettingsWindow");

        let dark_brush = CreateSolidBrush(COLORREF(0x00202020));

        let wnd_class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(settings_wnd_proc),
            hInstance: instance.into(),
            lpszClassName: class_name,
            hbrBackground: dark_brush,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wnd_class);

        let width = 380;
        let height = 370;

        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let x = (screen_w - width) / 2;
        let y = (screen_h - height) / 2;

        let hwnd = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class_name,
            w!("hovervol Settings"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(instance.into()),
            None,
        )?;

        // Enable Windows 10/11 Immersive Dark Title Bar
        let dark_mode = BOOL(1);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_mode as *const _ as _,
            std::mem::size_of::<BOOL>() as u32,
        );

        // Create clean modern Segoe UI typography
        let font_normal = CreateFontW(
            -13,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        );

        let font_bold = CreateFontW(
            -13,
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        );

        // 1. Trigger Key row
        let lbl_trigger = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("Static"),
            w!("Trigger Modifier Key:"),
            WS_CHILD | WS_VISIBLE,
            24,
            22,
            160,
            20,
            Some(hwnd),
            None,
            Some(instance.into()),
            None,
        )?;

        let h_combo_trigger = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("ComboBox"),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_TABSTOP,
            190,
            18,
            150,
            160,
            Some(hwnd),
            Some(HMENU(IDC_COMBO_TRIGGER as *mut _)),
            Some(instance.into()),
            None,
        )?;

        for key in TRIGGER_KEYS {
            let wide: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = SendMessageW(
                h_combo_trigger,
                CB_ADDSTRING,
                Some(WPARAM(0)),
                Some(LPARAM(wide.as_ptr() as isize)),
            );
        }

        // 2. Volume Step row
        let lbl_step = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("Static"),
            w!("Volume Step per Notch:"),
            WS_CHILD | WS_VISIBLE,
            24,
            62,
            160,
            20,
            Some(hwnd),
            None,
            Some(instance.into()),
            None,
        )?;

        let h_label_pct = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("Static"),
            w!("2%"),
            WS_CHILD | WS_VISIBLE,
            190,
            62,
            60,
            20,
            Some(hwnd),
            Some(HMENU(IDC_LABEL_PCT as *mut _)),
            Some(instance.into()),
            None,
        )?;

        let h_trackbar_step = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("msctls_trackbar32"),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(TBS_AUTOTICKS as u32) | WS_TABSTOP,
            22,
            86,
            320,
            30,
            Some(hwnd),
            Some(HMENU(IDC_TRACKBAR_STEP as *mut _)),
            Some(instance.into()),
            None,
        )?;

        let _ = SendMessageW(
            h_trackbar_step,
            TBM_SETRANGEMIN,
            Some(WPARAM(1)),
            Some(LPARAM(1)),
        );
        let _ = SendMessageW(
            h_trackbar_step,
            TBM_SETRANGEMAX,
            Some(WPARAM(1)),
            Some(LPARAM(10)),
        );

        // 3. Checkboxes
        let h_chk_startup = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("Button"),
            w!("Run on Windows startup"),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            24,
            128,
            320,
            22,
            Some(hwnd),
            Some(HMENU(IDC_CHK_STARTUP as *mut _)),
            Some(instance.into()),
            None,
        )?;

        let h_chk_osd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("Button"),
            w!("Show on-screen display (OSD) volume pill"),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            24,
            158,
            320,
            22,
            Some(hwnd),
            Some(HMENU(IDC_CHK_OSD as *mut _)),
            Some(instance.into()),
            None,
        )?;

        let h_chk_taskbar = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("Button"),
            w!("Enable taskbar icon hovering (Windows 11)"),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            24,
            188,
            320,
            22,
            Some(hwnd),
            Some(HMENU(IDC_CHK_TASKBAR as *mut _)),
            Some(instance.into()),
            None,
        )?;

        let h_chk_fallback = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("Button"),
            w!("Fallback to Master Volume on empty space"),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            24,
            218,
            320,
            22,
            Some(hwnd),
            Some(HMENU(IDC_CHK_FALLBACK as *mut _)),
            Some(instance.into()),
            None,
        )?;

        // 4. Action Buttons
        let btn_save = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("Button"),
            w!("Save & Apply"),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32) | WS_TABSTOP,
            140,
            275,
            105,
            32,
            Some(hwnd),
            Some(HMENU(IDC_BTN_SAVE as *mut _)),
            Some(instance.into()),
            None,
        )?;

        let btn_cancel = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("Button"),
            w!("Cancel"),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP,
            255,
            275,
            88,
            32,
            Some(hwnd),
            Some(HMENU(IDC_BTN_CANCEL as *mut _)),
            Some(instance.into()),
            None,
        )?;

        // Apply Segoe UI font to all child controls
        let controls = [
            lbl_trigger,
            h_combo_trigger,
            lbl_step,
            h_label_pct,
            h_trackbar_step,
            h_chk_startup,
            h_chk_osd,
            h_chk_taskbar,
            h_chk_fallback,
            btn_save,
            btn_cancel,
        ];

        for c in controls {
            let _ = SendMessageW(
                c,
                WM_SETFONT,
                Some(WPARAM(font_normal.0 as usize)),
                Some(LPARAM(1)),
            );
        }
        let _ = SendMessageW(
            h_label_pct,
            WM_SETFONT,
            Some(WPARAM(font_bold.0 as usize)),
            Some(LPARAM(1)),
        );

        let state = Box::new(SettingsState {
            hwnd,
            h_combo_trigger,
            h_trackbar_step,
            h_label_pct,
            h_chk_startup,
            h_chk_osd,
            h_chk_taskbar,
            h_chk_fallback,
            font_normal,
            font_bold,
            dark_brush,
            current_step_pct: 2,
            last_displayed_pct: 2,
        });

        let raw_ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_ptr as isize);
        SETTINGS_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        Ok(hwnd)
    }
}

/// Display the Settings dialog and populate controls with current settings
pub fn show_settings_window() {
    let hwnd_val = SETTINGS_HWND.load(Ordering::SeqCst);
    if hwnd_val == 0 {
        return;
    }
    let hwnd = HWND(hwnd_val as *mut _);
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState };
    if ptr.is_null() {
        return;
    }
    let state = unsafe { &mut *ptr };

    let cfg = crate::get_config();

    unsafe {
        // Populate trigger key
        let cur_key = cfg.trigger_key.to_lowercase();
        let sel_idx = TRIGGER_KEYS
            .iter()
            .position(|k| k.to_lowercase() == cur_key)
            .unwrap_or(0);
        let _ = SendMessageW(
            state.h_combo_trigger,
            CB_SETCURSEL,
            Some(WPARAM(sel_idx)),
            Some(LPARAM(0)),
        );

        // Populate trackbar and label
        let step_pct = ((cfg.step * 100.0).round() as i32).clamp(1, 10);
        state.current_step_pct = step_pct;
        state.last_displayed_pct = step_pct;

        let _ = SendMessageW(
            state.h_trackbar_step,
            TBM_SETPOS,
            Some(WPARAM(1)),
            Some(LPARAM(step_pct as isize)),
        );
        let text = format!("{}%", step_pct);
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = SetWindowTextW(state.h_label_pct, PCWSTR(wide.as_ptr()));

        // Populate checkboxes
        let is_startup = tray::is_autostart_enabled();
        let _ = SendMessageW(
            state.h_chk_startup,
            BM_SETCHECK,
            Some(WPARAM(if is_startup {
                BST_CHECKED.0 as usize
            } else {
                BST_UNCHECKED.0 as usize
            })),
            Some(LPARAM(0)),
        );

        let _ = SendMessageW(
            state.h_chk_osd,
            BM_SETCHECK,
            Some(WPARAM(if cfg.show_osd {
                BST_CHECKED.0 as usize
            } else {
                BST_UNCHECKED.0 as usize
            })),
            Some(LPARAM(0)),
        );

        let _ = SendMessageW(
            state.h_chk_taskbar,
            BM_SETCHECK,
            Some(WPARAM(if cfg.taskbar_icon_inspection {
                BST_CHECKED.0 as usize
            } else {
                BST_UNCHECKED.0 as usize
            })),
            Some(LPARAM(0)),
        );

        let _ = SendMessageW(
            state.h_chk_fallback,
            BM_SETCHECK,
            Some(WPARAM(if cfg.fallback_to_master {
                BST_CHECKED.0 as usize
            } else {
                BST_UNCHECKED.0 as usize
            })),
            Some(LPARAM(0)),
        );

        // Show window and bring to front
        let _ = ShowWindow(state.hwnd, SW_SHOW);
        let _ = SetForegroundWindow(state.hwnd);
    }
}
