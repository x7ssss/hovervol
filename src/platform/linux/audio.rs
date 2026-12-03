// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

use std::cell::UnsafeCell;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use libpulse_binding as pulse;
use pulse::callbacks::ListResult;
use pulse::context::{Context, FlagSet as ContextFlagSet, State as ContextState};
use pulse::mainloop::threaded::Mainloop;
use pulse::operation::{Operation, State as OperationState};
use pulse::proplist::properties;
use pulse::volume::{ChannelVolumes, Volume};

use crate::types::{AppResult, VolumeUpdate};

use super::kwin::WindowInfo;

struct AdjustRequest {
    window: WindowInfo,
    delta: f32,
    fallback_to_master: bool,
    debug_mode: bool,
    reply_tx: mpsc::SyncSender<Option<VolumeUpdate>>,
}

enum AudioCommand {
    Adjust(AdjustRequest),
    Shutdown,
}

/// Client handle to the dedicated persistent PulseAudio mainloop worker thread.
pub struct AudioClient {
    cmd_tx: mpsc::Sender<AudioCommand>,
    worker: Option<JoinHandle<()>>,
}

impl AudioClient {
    /// Spawn the persistent PulseAudio worker thread and wait for the context to become ready.
    pub fn new(debug_mode: bool) -> AppResult<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<AudioCommand>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

        let worker = thread::Builder::new()
            .name("hovervol_pulse_worker".into())
            .spawn(move || {
                run_pulse_worker(cmd_rx, ready_tx, debug_mode);
            })?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                cmd_tx,
                worker: Some(worker),
            }),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err.into())
            }
            Err(e) => {
                let _ = worker.join();
                Err(format!("PulseAudio worker exited during initialization: {}", e).into())
            }
        }
    }

    /// Dispatch a volume adjustment for the resolved window and wait for completion.
    pub fn adjust_volume(
        &self,
        window: &WindowInfo,
        delta: f32,
        fallback_to_master: bool,
        debug_mode: bool,
    ) -> Option<VolumeUpdate> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let req = AdjustRequest {
            window: window.clone(),
            delta,
            fallback_to_master,
            debug_mode,
            reply_tx,
        };

        if self.cmd_tx.send(AudioCommand::Adjust(req)).is_err() {
            return None;
        }

        reply_rx.recv().ok().flatten()
    }
}

impl Drop for AudioClient {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(AudioCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Debug, Clone)]
struct SinkInputSnapshot {
    index: u32,
    stream_name: String,
    pid: Option<u32>,
    binary: String,
    app_name: String,
    app_id: String,
    volume: ChannelVolumes,
    mute: bool,
    corked: bool,
    has_volume: bool,
    volume_writable: bool,
    buffer_usec: u64,
    sink_usec: u64,
}

#[derive(Debug, Clone)]
struct SinkSnapshot {
    name: String,
    volume: ChannelVolumes,
    mute: bool,
}

struct PulseSession {
    context: Context,
    mainloop: Rc<UnsafeCell<Mainloop>>,
}

impl PulseSession {
    fn connect(debug_mode: bool) -> Result<Self, String> {
        let mainloop = Rc::new(UnsafeCell::new(
            Mainloop::new().ok_or_else(|| "Failed to allocate PulseAudio mainloop".to_string())?,
        ));

        unsafe {
            (*mainloop.get()).set_name("hovervol_pa_loop");
        }

        let mut context = Context::new(unsafe { &*mainloop.get() }, "hovervol")
            .ok_or_else(|| "Failed to create PulseAudio context".to_string())?;

        let ml_cb = Rc::clone(&mainloop);
        context.set_state_callback(Some(Box::new(move || {
            unsafe {
                (*ml_cb.get()).signal(false);
            }
        })));

        context
            .connect(None, ContextFlagSet::NOFLAGS, None)
            .map_err(|e| format!("Failed to connect to PulseAudio/PipeWire: {}", e))?;

        unsafe {
            (*mainloop.get()).lock();
            if let Err(e) = (*mainloop.get()).start() {
                (*mainloop.get()).unlock();
                return Err(format!("Failed to start PulseAudio mainloop thread: {}", e));
            }
        }

        let connect_res = loop {
            match context.get_state() {
                ContextState::Ready => break Ok(()),
                ContextState::Failed | ContextState::Terminated => {
                    let err = context.errno();
                    break Err(format!("PulseAudio context failed to become ready: {}", err));
                }
                _ => unsafe {
                    (*mainloop.get()).wait();
                },
            }
        };

        context.set_state_callback(None);
        unsafe {
            (*mainloop.get()).unlock();
        }

        if let Err(err) = connect_res {
            unsafe {
                (*mainloop.get()).stop();
            }
            return Err(err);
        }

        if debug_mode {
            println!("[hovervol] Persistent PulseAudio/PipeWire context ready.");
        }

        Ok(Self { context, mainloop })
    }

    fn is_ready(&self) -> bool {
        self.context.get_state() == ContextState::Ready
    }

    #[inline]
    fn lock(&self) {
        unsafe {
            (*self.mainloop.get()).lock();
        }
    }

    #[inline]
    fn unlock(&self) {
        unsafe {
            (*self.mainloop.get()).unlock();
        }
    }

    fn wait_for_op<C: ?Sized>(&self, op: &Operation<C>, done: &AtomicBool) {
        while !done.load(Ordering::Acquire) {
            if op.get_state() == OperationState::Cancelled || !self.context.get_state().is_good() {
                break;
            }
            unsafe {
                (*self.mainloop.get()).wait();
            }
        }
    }

    fn list_sink_inputs(&self) -> Vec<SinkInputSnapshot> {
        let results = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(AtomicBool::new(false));

        let results_cb = Arc::clone(&results);
        let done_cb = Arc::clone(&done);
        let ml_cb = Rc::clone(&self.mainloop);

        let introspector = self.context.introspect();
        let op = introspector.get_sink_input_info_list(move |res| match res {
            ListResult::Item(info) => {
                let stream_name = info
                    .name
                    .as_ref()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let pid = info
                    .proplist
                    .get_str(properties::APPLICATION_PROCESS_ID)
                    .and_then(|s| s.trim().parse::<u32>().ok());
                let binary = info
                    .proplist
                    .get_str(properties::APPLICATION_PROCESS_BINARY)
                    .unwrap_or_default();
                let app_name = info
                    .proplist
                    .get_str(properties::APPLICATION_NAME)
                    .unwrap_or_default();
                let app_id = info
                    .proplist
                    .get_str(properties::APPLICATION_ID)
                    .unwrap_or_default();

                if let Ok(mut guard) = results_cb.lock() {
                    guard.push(SinkInputSnapshot {
                        index: info.index,
                        stream_name,
                        pid,
                        binary,
                        app_name,
                        app_id,
                        volume: info.volume,
                        mute: info.mute,
                        corked: info.corked,
                        has_volume: info.has_volume,
                        volume_writable: info.volume_writable,
                        buffer_usec: info.buffer_usec.0,
                        sink_usec: info.sink_usec.0,
                    });
                }
            }
            ListResult::End | ListResult::Error => {
                done_cb.store(true, Ordering::Release);
                unsafe {
                    (*ml_cb.get()).signal(false);
                }
            }
        });

        self.wait_for_op(&op, &done);

        results
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn get_default_sink(&self) -> Option<SinkSnapshot> {
        let default_name = Arc::new(Mutex::new(None::<String>));
        let done = Arc::new(AtomicBool::new(false));

        let name_cb = Arc::clone(&default_name);
        let done_cb = Arc::clone(&done);
        let ml_cb = Rc::clone(&self.mainloop);

        let introspector = self.context.introspect();
        let op = introspector.get_server_info(move |info| {
            if let Ok(mut guard) = name_cb.lock() {
                *guard = info.default_sink_name.as_ref().map(|s| s.to_string());
            }
            done_cb.store(true, Ordering::Release);
            unsafe {
                (*ml_cb.get()).signal(false);
            }
        });

        self.wait_for_op(&op, &done);

        let sink_name = default_name.lock().ok()?.clone()?;

        let sink_info = Arc::new(Mutex::new(None::<SinkSnapshot>));
        let sink_done = Arc::new(AtomicBool::new(false));

        let sink_cb = Arc::clone(&sink_info);
        let sink_done_cb = Arc::clone(&sink_done);
        let sink_ml_cb = Rc::clone(&self.mainloop);
        let sink_name_for_cb = sink_name.clone();

        let op2 = introspector.get_sink_info_by_name(&sink_name, move |res| match res {
            ListResult::Item(info) => {
                if let Ok(mut guard) = sink_cb.lock() {
                    *guard = Some(SinkSnapshot {
                        name: info
                            .name
                            .as_ref()
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| sink_name_for_cb.clone()),
                        volume: info.volume,
                        mute: info.mute,
                    });
                }
            }
            ListResult::End | ListResult::Error => {
                sink_done_cb.store(true, Ordering::Release);
                unsafe {
                    (*sink_ml_cb.get()).signal(false);
                }
            }
        });

        self.wait_for_op(&op2, &sink_done);

        let result = sink_info.lock().ok().and_then(|guard| guard.clone());
        result
    }

    fn run_bool_op<F>(&self, start: F) -> bool
    where
        F: FnOnce(Box<dyn FnMut(bool) + 'static>) -> Operation<dyn FnMut(bool)>,
    {
        let done = Arc::new(AtomicBool::new(false));
        let ok = Arc::new(AtomicBool::new(false));
        let done_cb = Arc::clone(&done);
        let ok_cb = Arc::clone(&ok);
        let ml_cb = Rc::clone(&self.mainloop);

        let op = start(Box::new(move |success| {
            ok_cb.store(success, Ordering::Release);
            done_cb.store(true, Ordering::Release);
            unsafe {
                (*ml_cb.get()).signal(false);
            }
        }));
        self.wait_for_op(&op, &done);
        ok.load(Ordering::Acquire)
    }

    fn set_sink_input_mute(&self, index: u32, mute: bool) {
        let mut introspector = self.context.introspect();
        self.run_bool_op(|cb| introspector.set_sink_input_mute(index, mute, Some(cb)));
    }

    fn set_sink_input_volume(&self, index: u32, volume: &ChannelVolumes) -> bool {
        let mut introspector = self.context.introspect();
        self.run_bool_op(|cb| introspector.set_sink_input_volume(index, volume, Some(cb)))
    }

    fn set_sink_mute_by_name(&self, name: &str, mute: bool) {
        let mut introspector = self.context.introspect();
        self.run_bool_op(|cb| introspector.set_sink_mute_by_name(name, mute, Some(cb)));
    }

    fn set_sink_volume_by_name(&self, name: &str, volume: &ChannelVolumes) -> bool {
        let mut introspector = self.context.introspect();
        self.run_bool_op(|cb| introspector.set_sink_volume_by_name(name, volume, Some(cb)))
    }
}

impl Drop for PulseSession {
    fn drop(&mut self) {
        if self.context.get_state().is_good() {
            self.lock();
            self.context.disconnect();
            self.unlock();
        }
        unsafe {
            (*self.mainloop.get()).stop();
        }
    }
}

fn run_pulse_worker(
    cmd_rx: mpsc::Receiver<AudioCommand>,
    ready_tx: mpsc::SyncSender<Result<(), String>>,
    debug_mode: bool,
) {
    let mut session = match PulseSession::connect(debug_mode) {
        Ok(s) => {
            if debug_mode {
                let start = Instant::now();
                s.lock();
                let initial_inputs = s.list_sink_inputs();
                s.unlock();
                log_sink_inputs(
                    "Initial PulseAudio/PipeWire SinkInputInfo list",
                    &initial_inputs,
                    start.elapsed().as_micros(),
                );
            }
            let _ = ready_tx.send(Ok(()));
            s
        }
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            AudioCommand::Shutdown => break,
            AudioCommand::Adjust(req) => {
                if !session.is_ready() {
                    if req.debug_mode {
                        println!("[DEBUG] PulseAudio context disconnected; reconnecting...");
                    }
                    match PulseSession::connect(req.debug_mode) {
                        Ok(new_session) => session = new_session,
                        Err(e) => {
                            if req.debug_mode {
                                println!("[DEBUG] PulseAudio reconnect failed: {}", e);
                            }
                            let _ = req.reply_tx.send(None);
                            continue;
                        }
                    }
                }

                let update = process_adjust(&session, &req);
                let _ = req.reply_tx.send(update);
            }
        }
    }
}

fn log_sink_inputs(label: &str, inputs: &[SinkInputSnapshot], query_us: u128) {
    println!(
        "[DEBUG] {} ({} active, queried in {} µs):",
        label,
        inputs.len(),
        query_us
    );
    if inputs.is_empty() {
        println!("[DEBUG]   (none)");
        return;
    }

    for s in inputs {
        let vol_str = if s.has_volume && s.volume.len() > 0 {
            format!("{:.0}%", volume_scalar(s.volume) * 100.0)
        } else {
            "N/A".to_string()
        };
        println!(
            "[DEBUG]   SinkInput #{} | pid={:?} | binary=\"{}\" | app_name=\"{}\" | app_id=\"{}\" | stream=\"{}\" | vol={} | mute={} | corked={} | has_volume={} | writable={} | buffer_usec={} | sink_usec={}",
            s.index,
            s.pid,
            s.binary,
            s.app_name,
            s.app_id,
            s.stream_name,
            vol_str,
            s.mute,
            s.corked,
            s.has_volume,
            s.volume_writable,
            s.buffer_usec,
            s.sink_usec
        );
    }
}

fn process_adjust(session: &PulseSession, req: &AdjustRequest) -> Option<VolumeUpdate> {
    let total_start = if req.debug_mode {
        Some(Instant::now())
    } else {
        None
    };

    session.lock();
    let result = if req.window.is_desktop_or_dock {
        if req.debug_mode {
            println!("[DEBUG] Desktop/dock window detected -> adjusting Master Volume.");
        }
        adjust_master_sink(session, req.delta, req.debug_mode)
    } else {
        let list_start = if req.debug_mode {
            Some(Instant::now())
        } else {
            None
        };
        let sink_inputs = session.list_sink_inputs();
        if let Some(start) = list_start {
            log_sink_inputs(
                "Active PulseAudio/PipeWire SinkInputInfo entries",
                &sink_inputs,
                start.elapsed().as_micros(),
            );
        }

        if let Some(app_update) =
            adjust_matching_sink_inputs(session, &sink_inputs, &req.window, req.delta, req.debug_mode)
        {
            Some(app_update)
        } else if req.fallback_to_master {
            if req.debug_mode {
                println!(
                    "[DEBUG] No active sink input matched PID={} / class=\"{}\". Falling back to Master Volume.",
                    req.window.pid, req.window.resource_class
                );
            }
            adjust_master_sink(session, req.delta, req.debug_mode)
        } else {
            if req.debug_mode {
                println!(
                    "[DEBUG] No active sink input matched PID={} / class=\"{}\" (fallback_to_master=false).",
                    req.window.pid, req.window.resource_class
                );
            }
            None
        }
    };
    session.unlock();

    if let Some(start) = total_start {
        println!(
            "[DEBUG] PulseAudio/PipeWire audio adjust_volume latency: {} µs",
            start.elapsed().as_micros()
        );
    }

    result
}

fn adjust_matching_sink_inputs(
    session: &PulseSession,
    inputs: &[SinkInputSnapshot],
    window: &WindowInfo,
    delta: f32,
    debug_mode: bool,
) -> Option<VolumeUpdate> {
    let writable_inputs: Vec<&SinkInputSnapshot> = inputs
        .iter()
        .filter(|s| s.has_volume && s.volume_writable)
        .collect();

    // Tier 1: Direct PID match (`application.process.id == window.pid`)
    let mut matched: Vec<&SinkInputSnapshot> = if window.pid > 0 {
        writable_inputs
            .iter()
            .copied()
            .filter(|s| s.pid == Some(window.pid))
            .collect()
    } else {
        Vec::new()
    };

    let mut match_tier = "direct PID";

    // Tier 2: Walk `/proc/<sink_pid>/stat` parent PIDs upward for sandboxed/child processes
    if matched.is_empty() && window.pid > 0 {
        matched = writable_inputs
            .iter()
            .copied()
            .filter(|s| {
                s.pid
                    .is_some_and(|sink_pid| is_descendant_pid(sink_pid, window.pid))
            })
            .collect();
        match_tier = "parent PID (/proc/stat)";
    }

    // Tier 3: Fallback match `application.process.binary` or `application.name` against `resource_class`
    if matched.is_empty() && !window.resource_class.is_empty() {
        matched = writable_inputs
            .iter()
            .copied()
            .filter(|s| {
                matches_resource_class(&window.resource_class, &s.binary, &s.app_name, &s.app_id)
            })
            .collect();
        match_tier = "resource_class";
    }

    if matched.is_empty() {
        return None;
    }

    let mut final_volume = 0.0f32;
    let mut adjusted_count = 0usize;
    let mut display_name: Option<String> = None;

    for sink_input in matched {
        let op_start = if debug_mode {
            Some(Instant::now())
        } else {
            None
        };

        if delta > 0.0 && sink_input.mute {
            session.set_sink_input_mute(sink_input.index, false);
        }

        let (new_cv, new_scalar) = compute_stepped_volume(sink_input.volume, delta);
        if session.set_sink_input_volume(sink_input.index, &new_cv) {
            final_volume = new_scalar;
            adjusted_count += 1;

            if display_name.is_none() {
                display_name = Some(choose_friendly_app_name(window, sink_input));
            }

            if let Some(start) = op_start {
                println!(
                    "[DEBUG] Matched SinkInput #{} via {} (pid={:?}, binary=\"{}\", app_name=\"{}\", buffer_usec={}, sink_usec={}, set_vol_latency={} µs) -> {:.0}%",
                    sink_input.index,
                    match_tier,
                    sink_input.pid,
                    sink_input.binary,
                    sink_input.app_name,
                    sink_input.buffer_usec,
                    sink_input.sink_usec,
                    start.elapsed().as_micros(),
                    new_scalar * 100.0
                );
            }
        } else if let Some(start) = op_start {
            println!(
                "[DEBUG] Matched SinkInput #{} via {} (pid={:?}, binary=\"{}\", app_name=\"{}\") but set_sink_input_volume FAILED (latency={} µs)",
                sink_input.index,
                match_tier,
                sink_input.pid,
                sink_input.binary,
                sink_input.app_name,
                start.elapsed().as_micros()
            );
        }
    }

    if adjusted_count > 0 {
        Some(VolumeUpdate {
            app_name: display_name.unwrap_or_else(|| "Application".into()),
            volume: final_volume,
        })
    } else {
        None
    }
}

fn adjust_master_sink(
    session: &PulseSession,
    delta: f32,
    debug_mode: bool,
) -> Option<VolumeUpdate> {
    let start = if debug_mode {
        Some(Instant::now())
    } else {
        None
    };

    let Some(sink) = session.get_default_sink() else {
        if debug_mode {
            println!("[DEBUG] Failed to query Default Sink.");
        }
        return None;
    };

    if delta > 0.0 && sink.mute {
        session.set_sink_mute_by_name(&sink.name, false);
    }

    let (new_cv, new_scalar) = compute_stepped_volume(sink.volume, delta);
    if !session.set_sink_volume_by_name(&sink.name, &new_cv) {
        if debug_mode {
            println!("[DEBUG] Failed to set volume on Default Sink \"{}\".", sink.name);
        }
        return None;
    }

    if let Some(t) = start {
        println!(
            "[DEBUG] Adjusted Default Sink \"{}\" -> {:.0}% (latency={} µs)",
            sink.name,
            new_scalar * 100.0,
            t.elapsed().as_micros()
        );
    }

    Some(VolumeUpdate {
        app_name: "Master Volume".into(),
        volume: new_scalar,
    })
}

#[inline]
fn volume_scalar(cv: ChannelVolumes) -> f32 {
    (cv.avg().0 as f64 / Volume::NORMAL.0 as f64) as f32
}

fn compute_stepped_volume(current: ChannelVolumes, delta: f32) -> (ChannelVolumes, f32) {
    let current_scalar = volume_scalar(current);
    let new_scalar = (current_scalar + delta).clamp(0.0, 1.0);
    let target_pa = ((new_scalar as f64) * (Volume::NORMAL.0 as f64))
        .round()
        .clamp(Volume::MUTED.0 as f64, Volume::NORMAL.0 as f64) as u32;

    let mut updated = current;
    let channels = updated.len().max(1);
    updated.set(channels, Volume(target_pa));
    (updated, new_scalar)
}

/// Walk `/proc/<sink_pid>/stat` parent PIDs upward to determine if `sink_pid` descends from `target_pid`.
fn is_descendant_pid(sink_pid: u32, target_pid: u32) -> bool {
    if sink_pid <= 1 || target_pid <= 1 {
        return false;
    }
    if sink_pid == target_pid {
        return true;
    }

    let mut cur = sink_pid;
    let mut visited = HashSet::with_capacity(16);

    for _ in 0..32 {
        if !visited.insert(cur) {
            break;
        }
        let stat_path = format!("/proc/{}/stat", cur);
        let Ok(content) = fs::read_to_string(stat_path) else {
            break;
        };
        let Some(ppid) = parse_ppid_from_stat(&content) else {
            break;
        };
        if ppid == target_pid {
            return true;
        }
        if ppid <= 1 || ppid == cur {
            break;
        }
        cur = ppid;
    }

    false
}

/// Parse PPID from Linux `/proc/<pid>/stat`, safely handling spaces or parentheses in `(comm)`.
fn parse_ppid_from_stat(stat: &str) -> Option<u32> {
    let rparen = stat.rfind(')')?;
    let after_comm = stat.get(rparen + 1..)?;
    // Fields after `(comm)`: <state> <ppid> ...
    after_comm.split_whitespace().nth(1)?.parse::<u32>().ok()
}

fn matches_resource_class(
    resource_class: &str,
    binary: &str,
    app_name: &str,
    app_id: &str,
) -> bool {
    let rc_lower = resource_class.trim().to_lowercase();
    if rc_lower.is_empty() {
        return false;
    }

    let rc_norm = normalize_alnum(&rc_lower);
    let rc_tail = rc_lower
        .rsplit('.')
        .next()
        .filter(|seg| !matches!(*seg, "client" | "app" | "desktop" | "application"))
        .unwrap_or("");

    let bin_base = Path::new(binary)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(binary)
        .trim()
        .to_lowercase();
    let app_lower = app_name.trim().to_lowercase();
    let app_id_lower = app_id.trim().to_lowercase();

    for candidate in [&bin_base, &app_lower, &app_id_lower] {
        if candidate.is_empty() {
            continue;
        }

        if *candidate == rc_lower || (!rc_tail.is_empty() && *candidate == rc_tail) {
            return true;
        }

        let cand_norm = normalize_alnum(candidate);
        if !rc_norm.is_empty() && cand_norm == rc_norm {
            return true;
        }

        if candidate.len() >= 4 && rc_lower.len() >= 4 {
            if rc_lower.contains(candidate.as_str()) || candidate.contains(rc_lower.as_str()) {
                return true;
            }
        }
        if candidate.len() >= 4 && rc_tail.len() >= 4 {
            if rc_tail.contains(candidate.as_str()) || candidate.contains(rc_tail) {
                return true;
            }
        }
    }

    false
}

fn normalize_alnum(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn choose_friendly_app_name(window: &WindowInfo, sink_input: &SinkInputSnapshot) -> String {
    let bin_stem = Path::new(&sink_input.binary)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&sink_input.binary);

    for raw in [window.resource_class.as_str(), bin_stem, sink_input.app_name.as_str()] {
        if let Some(known) = known_friendly_name(raw) {
            return known.to_string();
        }
    }

    if !sink_input.app_name.trim().is_empty() {
        return sink_input.app_name.trim().to_string();
    }
    if !bin_stem.trim().is_empty() {
        return capitalize_first(bin_stem.trim());
    }
    if !window.resource_class.trim().is_empty() {
        return capitalize_first(window.resource_class.trim());
    }
    "Application".to_string()
}

fn known_friendly_name(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_lowercase();
    let tail = lower.rsplit('.').next().unwrap_or(&lower);
    match tail {
        "chrome" | "google-chrome" => Some("Google Chrome"),
        "chromium" => Some("Chromium"),
        "msedge" | "microsoft-edge" => Some("Microsoft Edge"),
        "firefox" => Some("Firefox"),
        "brave" | "brave-browser" => Some("Brave Browser"),
        "opera" => Some("Opera"),
        "spotify" => Some("Spotify"),
        "discord" | "vesktop" => Some("Discord"),
        "code" => Some("Visual Studio Code"),
        "vlc" => Some("VLC Media Player"),
        "steam" => Some("Steam"),
        "telegram" | "telegram-desktop" => Some("Telegram"),
        "slack" => Some("Slack"),
        _ => None,
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        matches_resource_class, parse_ppid_from_stat,
    };

    #[test]
    fn parses_ppid_with_spaces_and_parens_in_comm() {
        assert_eq!(
            parse_ppid_from_stat("4321 (Web Content) S 1234 4321 4321 0 -1 4194304"),
            Some(1234)
        );
        assert_eq!(
            parse_ppid_from_stat("9999 (AudioIPC (Client)) S 5555 9999 0"),
            Some(5555)
        );
    }

    #[test]
    fn matches_common_resource_classes() {
        assert!(matches_resource_class(
            "google-chrome",
            "/opt/google/chrome/chrome",
            "Google Chrome",
            ""
        ));
        assert!(matches_resource_class(
            "org.mozilla.firefox",
            "/usr/lib/firefox/firefox",
            "Firefox",
            "org.mozilla.firefox"
        ));
        assert!(matches_resource_class(
            "com.spotify.Client",
            "spotify",
            "Spotify",
            ""
        ));
        assert!(matches_resource_class(
            "discord",
            "/opt/discord/Discord",
            "WEBRTC VoiceEngine",
            ""
        ));
        assert!(matches_resource_class(
            "vlc",
            "/usr/bin/vlc",
            "VLC media player",
            ""
        ));
        assert!(!matches_resource_class(
            "konsole",
            "/usr/bin/firefox",
            "Firefox",
            ""
        ));
    }
}
