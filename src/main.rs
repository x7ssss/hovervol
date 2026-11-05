// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

#![windows_subsystem = "windows"]

mod audio;
mod config;
mod hook;
mod osd;
mod settings;
mod tray;

use std::env;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, sync_channel};
use std::sync::RwLock;
use std::thread;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Console::*;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;

use audio::AudioEngine;
use config::Config;
use hook::{HookGuard, ScrollEvent};
use osd::{OsdWindow, WM_APP_OSD_UPDATE};

static MAIN_THREAD_ID: AtomicU32 = AtomicU32::new(0);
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

/// Console Ctrl handler to support graceful SIGINT / Ctrl+C termination
unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> windows::core::BOOL {
    match ctrl_type {
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT => {
            println!("\n[hovervol] Shutting down cleanly...");
            let tid = MAIN_THREAD_ID.load(Ordering::SeqCst);
            if tid != 0 {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            windows::core::BOOL(1)
        }
        _ => windows::core::BOOL(0),
    }
}

fn main() -> Result<()> {
    // Check for --debug command line flag
    let args: Vec<String> = env::args().collect();
    let debug_mode = args.iter().any(|arg| {
        arg.eq_ignore_ascii_case("--debug")
            || arg.eq_ignore_ascii_case("-d")
            || arg.eq_ignore_ascii_case("/debug")
    });

    if debug_mode {
        unsafe {
            // Attach to the calling parent process's console or allocate a new console window
            let _ = AttachConsole(ATTACH_PARENT_PROCESS).is_ok() || AllocConsole().is_ok();
        }
        println!("=====================================================");
        println!("  hovervol - Ultra-Low-Latency Audio Utility         ");
        println!("  Hold Modifier + Scroll Wheel to Adjust App Volume  ");
        println!("=====================================================");
        println!("*** WINDOWS 11 DIAGNOSTICS & TESTING MODE ACTIVE ***");
        println!("Hold modifier and scroll over any window or taskbar icon");
        println!("to inspect real-time target resolution and latency logs.");
        println!("-----------------------------------------------------");
    }

    // 1. Load initial configuration
    let config = Config::load(debug_mode);
    update_config(config.clone());

    if debug_mode {
        println!("[hovervol] Trigger key      : {}", config.trigger_key);
        println!("[hovervol] Volume step      : {:.1}%", config.step * 100.0);
        println!("[hovervol] Show OSD         : {}", config.show_osd);
        println!("[hovervol] Taskbar inspect  : {}", config.taskbar_icon_inspection);
        println!("[hovervol] Master fallback  : {}", config.fallback_to_master);
        println!("[hovervol] Diagnostic mode  : {}", config.debug_mode);
    }

    // Save main thread ID for signal dispatch
    let main_thread_id = unsafe { GetCurrentThreadId() };
    MAIN_THREAD_ID.store(main_thread_id, Ordering::SeqCst);

    // Set console ctrl handler for clean exit on Ctrl+C / Close if in console
    if debug_mode {
        unsafe {
            let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), true);
        }
    }

    // 2. Setup channels
    // Non-blocking bounded channel from Mouse Hook -> Worker Thread
    let (scroll_tx, scroll_rx) = sync_channel::<ScrollEvent>(64);
    // Channel from Worker Thread -> OSD Window
    let (osd_tx, osd_rx) = channel();

    // 3. Initialize OSD Layered Window
    let osd_window = OsdWindow::new(config.osd_duration_ms, osd_rx)?;
    let osd_hwnd = osd_window.hwnd;
    let osd_hwnd_val = osd_hwnd.0 as isize;

    // 4. Initialize System Tray Icon
    if let Err(e) = tray::init_tray(osd_hwnd, &config.trigger_key) {
        if debug_mode {
            eprintln!("[hovervol] Notice: Could not register tray icon: {}", e);
        }
    } else if debug_mode {
        println!("[hovervol] System tray icon registered.");
    }

    // 5. Initialize Native Win32 Settings Window (hidden by default)
    if let Err(e) = settings::init_settings_window() {
        if debug_mode {
            eprintln!("[hovervol] Notice: Could not initialize settings window: {}", e);
        }
    } else if debug_mode {
        println!("[hovervol] Settings window initialized.");
    }

    // 6. Spawn Background Audio & Resolution Worker Thread
    let worker_handle = thread::Builder::new()
        .name("hovervol_audio_worker".into())
        .spawn(move || {
            let engine = match AudioEngine::new() {
                Ok(eng) => eng,
                Err(e) => {
                    eprintln!("[hovervol] Fatal: Failed to initialize audio engine: {}", e);
                    return;
                }
            };

            let osd_hwnd = HWND(osd_hwnd_val as *mut _);
            if get_config().debug_mode {
                println!("[hovervol] Background worker thread initialized with COM.");
            }

            while let Ok(event) = scroll_rx.recv() {
                let cur_config = get_config();
                if let Some(update) = engine.handle_scroll(&event, &cur_config) {
                    if cur_config.show_osd {
                        let _ = osd_tx.send(update);
                        unsafe {
                            let _ = PostMessageW(
                                Some(osd_hwnd),
                                WM_APP_OSD_UPDATE,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                }
            }
            if get_config().debug_mode {
                println!("[hovervol] Audio worker thread exited.");
            }
        })
        .expect("Failed to spawn audio worker thread");

    // 7. Install Low-Level Mouse Hook on Main UI Thread
    let hook_guard = HookGuard::install(config.trigger_vk(), scroll_tx)?;
    if debug_mode {
        println!("[hovervol] Hook active. Ready! (Press Ctrl+C to exit)");
    }

    // 8. Main Thread Message Pump
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // 9. Cleanup
    tray::remove_tray();
    drop(hook_guard);
    drop(worker_handle);

    if debug_mode {
        println!("[hovervol] Terminated successfully.");
    }
    Ok(())
}
