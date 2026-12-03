// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use evdev::{Device, EventSummary, KeyCode, RelativeAxisCode, SynchronizationCode};

use crate::types::{AppResult, TriggerKey};

/// Movement threshold (in raw relative evdev units) while modifier is held
/// before invalidating the cached window target.
const POINTER_INVALIDATE_THRESHOLD: i32 = 16;

/// Scroll event emitted by the Linux evdev input monitor.
#[derive(Debug, Clone, Copy)]
pub struct LinuxScrollEvent {
    pub delta_notches: f32,
    pub timestamp: Instant,
    pub epoch: u64,
}

/// Shared lock-free input state across evdev reader threads.
pub struct InputState {
    modifier_devices: AtomicUsize,
    pointer_epoch: AtomicU64,
    acc_dx: AtomicI32,
    acc_dy: AtomicI32,
}

impl InputState {
    fn new() -> Self {
        Self {
            modifier_devices: AtomicUsize::new(0),
            pointer_epoch: AtomicU64::new(1),
            acc_dx: AtomicI32::new(0),
            acc_dy: AtomicI32::new(0),
        }
    }

    pub fn is_modifier_down(&self) -> bool {
        self.modifier_devices.load(Ordering::Acquire) > 0
    }

    pub fn pointer_epoch(&self) -> u64 {
        self.pointer_epoch.load(Ordering::Acquire)
    }

    fn set_device_held(&self, now_held: bool) {
        if now_held {
            let prev = self.modifier_devices.fetch_add(1, Ordering::AcqRel);
            if prev == 0 {
                self.acc_dx.store(0, Ordering::Release);
                self.acc_dy.store(0, Ordering::Release);
                self.pointer_epoch.fetch_add(1, Ordering::AcqRel);
            }
        } else {
            // Saturating decrement in case of unexpected state transition
            let mut prev = self.modifier_devices.load(Ordering::Acquire);
            while prev > 0 {
                match self.modifier_devices.compare_exchange_weak(
                    prev,
                    prev - 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        if prev == 1 {
                            self.acc_dx.store(0, Ordering::Release);
                            self.acc_dy.store(0, Ordering::Release);
                            self.pointer_epoch.fetch_add(1, Ordering::AcqRel);
                        }
                        break;
                    }
                    Err(actual) => prev = actual,
                }
            }
        }
    }

    fn record_pointer_motion(&self, dx: i32, dy: i32) {
        if !self.is_modifier_down() {
            return;
        }

        let total_dx = if dx != 0 {
            self.acc_dx.fetch_add(dx, Ordering::AcqRel) + dx
        } else {
            self.acc_dx.load(Ordering::Acquire)
        };

        let total_dy = if dy != 0 {
            self.acc_dy.fetch_add(dy, Ordering::AcqRel) + dy
        } else {
            self.acc_dy.load(Ordering::Acquire)
        };

        if total_dx.abs().saturating_add(total_dy.abs()) > POINTER_INVALIDATE_THRESHOLD {
            self.acc_dx.store(0, Ordering::Release);
            self.acc_dy.store(0, Ordering::Release);
            self.pointer_epoch.fetch_add(1, Ordering::AcqRel);
        }
    }
}

/// Resolve evdev `KeyCode` values corresponding to the configured trigger key.
pub fn resolve_trigger_key(raw: &str) -> TriggerKey {
    match TriggerKey::parse(raw) {
        Ok(key) => key,
        Err(unknown) => {
            eprintln!(
                "[hovervol] Warning: Unknown trigger_key '{}', defaulting to Alt",
                unknown
            );
            TriggerKey::Alt
        }
    }
}

fn trigger_keycodes(key: TriggerKey) -> &'static [KeyCode] {
    match key {
        TriggerKey::Alt => &[KeyCode::KEY_LEFTALT, KeyCode::KEY_RIGHTALT],
        TriggerKey::Ctrl => &[KeyCode::KEY_LEFTCTRL, KeyCode::KEY_RIGHTCTRL],
        TriggerKey::Shift => &[KeyCode::KEY_LEFTSHIFT, KeyCode::KEY_RIGHTSHIFT],
        TriggerKey::Mouse4 => &[KeyCode::BTN_SIDE, KeyCode::BTN_BACK],
        TriggerKey::Mouse5 => &[KeyCode::BTN_EXTRA, KeyCode::BTN_FORWARD],
    }
}

fn device_capabilities(dev: &Device, target_keys: &[KeyCode]) -> (bool, bool) {
    let supports_trigger = dev
        .supported_keys()
        .is_some_and(|keys| target_keys.iter().any(|k| keys.contains(*k)));

    let supports_pointer = dev.supported_relative_axes().is_some_and(|axes| {
        axes.contains(RelativeAxisCode::REL_WHEEL)
            || axes.contains(RelativeAxisCode::REL_WHEEL_HI_RES)
            || axes.contains(RelativeAxisCode::REL_X)
            || axes.contains(RelativeAxisCode::REL_Y)
    });

    (supports_trigger, supports_pointer)
}

fn print_permission_error() {
    eprintln!("[hovervol] Error: Permission denied while opening /dev/input devices.");
    eprintln!("[hovervol] To allow hovervol to read keyboard and mouse events on Linux:");
    eprintln!("  1. Add your user to the `input` group:");
    eprintln!("       sudo usermod -aG input $USER");
    eprintln!("  2. Log out and log back in (or reboot) for group membership to take effect.");
}

/// Start monitoring `/dev/input/event*` devices in read-only mode.
pub fn start_monitor(
    trigger_key: TriggerKey,
    scroll_tx: SyncSender<LinuxScrollEvent>,
    debug_mode: bool,
) -> AppResult<()> {
    let target_keys = trigger_keycodes(trigger_key);
    let entries = match fs::read_dir("/dev/input") {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            if debug_mode {
                println!(
                    "[DEBUG] /dev/input scan failed: PermissionDenied ({})",
                    e
                );
            }
            print_permission_error();
            return Err(Box::new(e));
        }
        Err(e) => {
            if debug_mode {
                println!("[DEBUG] /dev/input scan failed: {}", e);
            }
            return Err(format!("Failed to read /dev/input: {}", e).into());
        }
    };

    let mut candidate_paths: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name() {
            if name.as_bytes().starts_with(b"event") {
                candidate_paths.push(path);
            }
        }
    }
    candidate_paths.sort();

    if debug_mode {
        println!(
            "[DEBUG] Scanning {} /dev/input/event* device(s) for {:?} (keycodes={:?})...",
            candidate_paths.len(),
            trigger_key,
            target_keys
        );
    }

    let mut devices: Vec<(PathBuf, Device)> = Vec::new();
    let mut permission_denied_count = 0usize;

    for path in candidate_paths {
        match Device::open(&path) {
            Ok(dev) => {
                let dev_name = dev.name().unwrap_or("Unknown device");
                let (supports_trigger, supports_pointer) = device_capabilities(&dev, target_keys);
                let relevant = supports_trigger || supports_pointer;
                if debug_mode {
                    println!(
                        "[DEBUG]   {} -> OPENED (name=\"{}\", supports_trigger={}, supports_pointer={}, monitored={})",
                        path.display(),
                        dev_name,
                        supports_trigger,
                        supports_pointer,
                        relevant
                    );
                }
                if relevant {
                    devices.push((path, dev));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                permission_denied_count += 1;
                if debug_mode {
                    println!(
                        "[DEBUG]   {} -> PermissionDenied ({})",
                        path.display(),
                        e
                    );
                }
            }
            Err(e) => {
                if debug_mode {
                    println!(
                        "[DEBUG]   {} -> ERROR ({:?}: {})",
                        path.display(),
                        e.kind(),
                        e
                    );
                }
            }
        }
    }

    if devices.is_empty() {
        if permission_denied_count > 0 {
            if debug_mode {
                println!(
                    "[DEBUG] Input scan finished: 0 usable devices, {} device(s) hit PermissionDenied.",
                    permission_denied_count
                );
            }
            print_permission_error();
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Cannot open /dev/input/event* devices; add user to the `input` group",
            )
            .into());
        }

        if debug_mode {
            println!("[DEBUG] Input scan finished: 0 keyboard/pointer devices found in /dev/input.");
        }
        return Err(
            "No keyboard or pointer input devices were found in /dev/input".into(),
        );
    }

    let state = Arc::new(InputState::new());

    if debug_mode {
        println!(
            "[hovervol] Monitoring {} /dev/input device(s) for {:?} + scroll (permission_denied={}).",
            devices.len(),
            trigger_key,
            permission_denied_count
        );
    }

    for (idx, (path, dev)) in devices.into_iter().enumerate() {
        let dev_name = dev.name().unwrap_or("Unknown device").to_string();
        if debug_mode {
            println!(
                "[hovervol]   Input #{}: {} ({})",
                idx,
                dev_name,
                path.display()
            );
        }

        let state_clone = Arc::clone(&state);
        let tx_clone = scroll_tx.clone();

        thread::Builder::new()
            .name(format!("hovervol_evdev_{}", idx))
            .spawn(move || {
                run_device_loop(dev, path, target_keys, state_clone, tx_clone, debug_mode);
            })?;
    }

    Ok(())
}

fn run_device_loop(
    mut dev: Device,
    path: PathBuf,
    target_keys: &'static [KeyCode],
    state: Arc<InputState>,
    scroll_tx: SyncSender<LinuxScrollEvent>,
    debug_mode: bool,
) {
    let mut held_keys: HashSet<u16> = HashSet::new();

    if let Ok(key_state) = dev.get_key_state() {
        for &k in target_keys {
            if key_state.contains(k) {
                held_keys.insert(k.code());
            }
        }
        if !held_keys.is_empty() {
            state.set_device_held(true);
            if debug_mode {
                println!(
                    "[DEBUG] Trigger key initially HELD on {} (codes={:?}, modifier_down={}, epoch={})",
                    path.display(),
                    held_keys,
                    state.is_modifier_down(),
                    state.pointer_epoch()
                );
            }
        }
    }

    let mut frame_wheel = 0i32;
    let mut frame_hi_res = 0i32;
    let mut frame_dx = 0i32;
    let mut frame_dy = 0i32;

    loop {
        let events = match dev.fetch_events() {
            Ok(ev) => ev,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                if debug_mode {
                    println!(
                        "[DEBUG] Input device {} closed/disconnected: {}",
                        path.display(),
                        e
                    );
                }
                break;
            }
        };

        for ev in events {
            match ev.destructure() {
                EventSummary::Key(_, code, value) => {
                    if target_keys.contains(&code) {
                        let was_held = !held_keys.is_empty();
                        if value == 0 {
                            held_keys.remove(&code.code());
                        } else {
                            held_keys.insert(code.code());
                        }
                        let is_held = !held_keys.is_empty();
                        if was_held != is_held {
                            state.set_device_held(is_held);
                        }
                        if debug_mode && value != 2 {
                            let action = if value == 0 { "RELEASE" } else { "PRESS" };
                            println!(
                                "[DEBUG] Trigger key {} on {}: {:?} (code={}, value={}, modifier_down={}, epoch={})",
                                action,
                                path.display(),
                                code,
                                code.code(),
                                value,
                                state.is_modifier_down(),
                                state.pointer_epoch()
                            );
                        }
                    }
                }
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_X, value) => {
                    frame_dx = frame_dx.saturating_add(value);
                }
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_Y, value) => {
                    frame_dy = frame_dy.saturating_add(value);
                }
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_WHEEL, value) => {
                    frame_wheel = frame_wheel.saturating_add(value);
                }
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_WHEEL_HI_RES, value) => {
                    frame_hi_res = frame_hi_res.saturating_add(value);
                }
                EventSummary::Synchronization(_, SynchronizationCode::SYN_DROPPED, _) => {
                    frame_wheel = 0;
                    frame_hi_res = 0;
                    frame_dx = 0;
                    frame_dy = 0;
                }
                EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => {
                    if frame_dx != 0 || frame_dy != 0 {
                        state.record_pointer_motion(frame_dx, frame_dy);
                        frame_dx = 0;
                        frame_dy = 0;
                    }

                    let raw_wheel = frame_wheel;
                    let raw_hi_res = frame_hi_res;
                    // Prefer REL_WHEEL_HI_RES when present in the frame to avoid double-counting
                    // mice that emit both REL_WHEEL and REL_WHEEL_HI_RES in the same SYN_REPORT.
                    let delta_notches = if raw_hi_res != 0 {
                        raw_hi_res as f32 / 120.0
                    } else if raw_wheel != 0 {
                        raw_wheel as f32
                    } else {
                        0.0
                    };
                    frame_wheel = 0;
                    frame_hi_res = 0;

                    if delta_notches != 0.0 {
                        let modifier_down = state.is_modifier_down();
                        let epoch = state.pointer_epoch();
                        if debug_mode {
                            println!(
                                "[DEBUG] Scroll notch detected on {}: notches={:+.3} (REL_WHEEL={}, REL_WHEEL_HI_RES={}), modifier_down={}, epoch={}",
                                path.display(),
                                delta_notches,
                                raw_wheel,
                                raw_hi_res,
                                modifier_down,
                                epoch
                            );
                        }
                        if modifier_down {
                            if let Err(e) = scroll_tx.try_send(LinuxScrollEvent {
                                delta_notches,
                                timestamp: Instant::now(),
                                epoch,
                            }) {
                                if debug_mode {
                                    println!(
                                        "[DEBUG] Scroll event dropped (channel error: {})",
                                        e
                                    );
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if !held_keys.is_empty() {
        state.set_device_held(false);
    }
}
