// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU16, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Mutex;
use std::time::Instant;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::types::{Point, ScrollEvent, TriggerKey};

static HOOK_HANDLE: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(core::ptr::null_mut());
static TRIGGER_VK: AtomicU16 = AtomicU16::new(0);
static EVENT_SENDER: Mutex<Option<SyncSender<ScrollEvent>>> = Mutex::new(None);
static IS_PAUSED: AtomicBool = AtomicBool::new(false);

/// Resolve Windows virtual key code corresponding to `trigger_key`.
pub fn trigger_vk(trigger_key: &str) -> VIRTUAL_KEY {
    match TriggerKey::parse(trigger_key) {
        Ok(TriggerKey::Alt) => VK_MENU,
        Ok(TriggerKey::Ctrl) => VK_CONTROL,
        Ok(TriggerKey::Shift) => VK_SHIFT,
        Ok(TriggerKey::Mouse4) => VK_XBUTTON1,
        Ok(TriggerKey::Mouse5) => VK_XBUTTON2,
        Err(unknown) => {
            eprintln!(
                "[hovervol] Warning: Unknown trigger_key '{}', defaulting to Alt (VK_MENU)",
                unknown
            );
            VK_MENU
        }
    }
}

/// Ultra-fast check if the configured modifier is currently depressed
#[allow(dead_code)]
#[inline(always)]
pub fn is_modifier_down(trigger_key: &str) -> bool {
    let vk = trigger_vk(trigger_key);
    unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

/// Set trigger modifier key in-memory
pub fn set_trigger_vk(vk: VIRTUAL_KEY) {
    TRIGGER_VK.store(vk.0, Ordering::SeqCst);
}

/// Query if hovervol is currently paused
pub fn is_paused() -> bool {
    IS_PAUSED.load(Ordering::Relaxed)
}

/// Toggle hovervol paused state
pub fn toggle_paused() -> bool {
    !IS_PAUSED.fetch_xor(true, Ordering::SeqCst)
}

/// Set hovervol paused state
#[allow(dead_code)]
pub fn set_paused(paused: bool) {
    IS_PAUSED.store(paused, Ordering::SeqCst);
}

/// Ultra-low latency low-level mouse hook procedure.
/// Pass-through latency is sub-microsecond when the trigger key is not depressed or paused.
unsafe extern "system" fn low_level_mouse_proc(
    n_code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // If n_code < 0, Windows requires forwarding to CallNextHookEx immediately
    if n_code < 0 {
        return CallNextHookEx(None, n_code, wparam, lparam);
    }

    // Only inspect WM_MOUSEWHEEL; all other mouse events pass through instantly
    if wparam.0 as u32 != WM_MOUSEWHEEL {
        return CallNextHookEx(None, n_code, wparam, lparam);
    }

    // Fast check: is utility currently paused via tray menu?
    if IS_PAUSED.load(Ordering::Relaxed) {
        return CallNextHookEx(None, n_code, wparam, lparam);
    }

    // Fast check: is trigger modifier pressed?
    let vk = TRIGGER_VK.load(Ordering::Relaxed);
    let state = GetAsyncKeyState(vk as i32);
    if (state as u16 & 0x8000) == 0 {
        return CallNextHookEx(None, n_code, wparam, lparam);
    }

    // Trigger modifier IS held: capture high-resolution timestamp for latency diagnostics
    let timestamp = Instant::now();

    // Extract scroll delta and cursor coordinates
    let hook_struct = *(lparam.0 as *const MSLLHOOKSTRUCT);
    let raw_delta = (hook_struct.mouseData >> 16) as i16;
    let delta_notches = (raw_delta as f32) / (WHEEL_DELTA as f32);
    let pt = Point {
        x: hook_struct.pt.x,
        y: hook_struct.pt.y,
    };

    // Send across non-blocking channel to worker thread
    if let Ok(guard) = EVENT_SENDER.try_lock() {
        if let Some(ref sender) = *guard {
            let _ = sender.try_send(ScrollEvent {
                pt,
                delta_notches,
                timestamp,
            });
        }
    }

    // Swallow the wheel message so hovered window/taskbar does not scroll
    LRESULT(1)
}

/// RAII Guard ensuring hook unregistration on program exit or drop
pub struct HookGuard {
    _private: (),
}

impl HookGuard {
    /// Install the low-level mouse hook on the current thread's message queue
    pub fn install(trigger_vk: VIRTUAL_KEY, sender: SyncSender<ScrollEvent>) -> Result<Self> {
        TRIGGER_VK.store(trigger_vk.0, Ordering::SeqCst);
        {
            let mut guard = EVENT_SENDER.lock().unwrap();
            *guard = Some(sender);
        }

        unsafe {
            let hook = SetWindowsHookExW(
                WH_MOUSE_LL,
                Some(low_level_mouse_proc),
                None,
                0,
            )?;
            HOOK_HANDLE.store(hook.0, Ordering::SeqCst);
        }

        Ok(HookGuard { _private: () })
    }

    /// Explicitly unhook
    pub fn uninstall(&self) {
        let ptr = HOOK_HANDLE.swap(core::ptr::null_mut(), Ordering::SeqCst);
        if !ptr.is_null() {
            unsafe {
                let _ = UnhookWindowsHookEx(HHOOK(ptr));
            }
        }
    }
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        self.uninstall();
    }
}
