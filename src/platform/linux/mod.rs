// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

mod audio;
mod input;
mod kwin;
mod osd;

use std::sync::mpsc::sync_channel;

use crate::cli::CliArgs;
use crate::config::{self, Config};
use crate::types::AppResult;

use audio::AudioClient;
use input::LinuxScrollEvent;
use kwin::{KWinResolver, WindowInfo};

/// Run the Linux (KDE Plasma 6 / evdev / PulseAudio) hovervol backend.
pub fn run(args: &CliArgs) -> AppResult<()> {
    let debug_mode = args.debug;

    if debug_mode {
        println!("=====================================================");
        println!("  hovervol - Ultra-Low-Latency Audio Utility         ");
        println!("  Hold Modifier + Scroll Wheel to Adjust App Volume  ");
        println!("=====================================================");
        println!("*** LINUX KDE PLASMA 6 DIAGNOSTICS MODE ACTIVE ***");
        println!("Hold modifier and scroll over any window or panel");
        println!("to inspect KWin target resolution and latency logs.");
        println!("-----------------------------------------------------");
    }

    // 1. Load initial configuration
    let config = Config::load(debug_mode);
    config::update_config(config.clone());

    if debug_mode {
        println!("[hovervol] Trigger key      : {}", config.trigger_key);
        println!("[hovervol] Volume step      : {:.1}%", config.step * 100.0);
        println!("[hovervol] Show OSD         : {}", config.show_osd);
        println!("[hovervol] Master fallback  : {}", config.fallback_to_master);
        println!("[hovervol] Diagnostic mode  : {}", config.debug_mode);
    }

    let trigger_key = input::resolve_trigger_key(&config.trigger_key);
    if debug_mode {
        println!("[hovervol] Resolved trigger : {:?}", trigger_key);
    }

    // 2. Initialize KWin 6 D-Bus window resolver (session D-Bus + probe script)
    let mut kwin = KWinResolver::new(debug_mode)?;

    // 3. Initialize persistent PulseAudio / PipeWire worker
    let audio = AudioClient::new(debug_mode)?;

    // 4. Start read-only evdev input monitor threads
    let (scroll_tx, scroll_rx) = sync_channel::<LinuxScrollEvent>(64);
    input::start_monitor(trigger_key, scroll_tx, debug_mode)?;

    if debug_mode {
        println!("[hovervol] Input monitor active. Ready! (Press Ctrl+C to exit)");
    }

    // 5. Process scroll events sequentially on the resolver loop
    while let Ok(event) = scroll_rx.recv() {
        let cur_config = config::get_config();
        let delta = event.delta_notches * cur_config.step;

        if cur_config.debug_mode {
            println!(
                "\n[DEBUG] === Scroll Event: Notches: {:+.2} (delta: {:+.1}%) | Epoch: {} ===",
                event.delta_notches,
                delta * 100.0,
                event.epoch
            );
        }

        let window = match kwin.resolve_for_epoch(event.epoch, cur_config.debug_mode) {
            Ok(win) => {
                if cur_config.debug_mode {
                    println!(
                        "[DEBUG] Resolved Window: PID = {}, resource_class = \"{}\", caption = \"{}\", desktop_or_dock = {}",
                        win.pid, win.resource_class, win.caption, win.is_desktop_or_dock
                    );
                }
                win
            }
            Err(e) => {
                if cur_config.debug_mode {
                    println!("[DEBUG] KWin window resolution error: {}", e);
                }
                if !cur_config.fallback_to_master {
                    if cur_config.debug_mode {
                        println!(
                            "[DEBUG] Skipping volume adjustment (fallback_to_master=false)."
                        );
                    }
                    continue;
                }
                WindowInfo {
                    pid: 0,
                    resource_class: String::new(),
                    caption: String::new(),
                    is_desktop_or_dock: false,
                }
            }
        };

        let update = audio.adjust_volume(
            &window,
            delta,
            cur_config.fallback_to_master,
            cur_config.debug_mode,
        );

        if cur_config.debug_mode {
            let latency_us = event.timestamp.elapsed().as_micros();
            let latency_ms = latency_us as f64 / 1000.0;
            if let Some(ref upd) = update {
                println!(
                    "[DEBUG] Volume Adjusted: \"{}\" -> {:.0}%",
                    upd.app_name,
                    upd.volume * 100.0
                );
            } else {
                println!("[DEBUG] Volume Adjusted: None (no matching target or fallback disabled)");
            }
            println!(
                "[DEBUG] End-to-end Latency: {} µs ({:.3} ms)",
                latency_us, latency_ms
            );
        }

        if cur_config.show_osd {
            if let Some(ref upd) = update {
                osd::show_osd(kwin.connection(), upd, cur_config.debug_mode);
            }
        }
    }

    Ok(())
}
