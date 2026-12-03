// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

use zbus::blocking::Connection;
use zbus::interface;

use crate::types::AppResult;

const KWIN_DESTINATION: &str = "org.kde.KWin";
const KWIN_SCRIPTING_PATH: &str = "/Scripting";
const KWIN_SCRIPTING_IFACE: &str = "org.kde.kwin.Scripting";
const KWIN_SCRIPT_IFACE: &str = "org.kde.kwin.Script";

const DBUS_SERVICE_NAME: &str = "io.github.x7ssss.Hovervol";
const DBUS_OBJECT_PATH: &str = "/Hovervol";
const PROBE_PLUGIN_NAME: &str = "hovervol_probe";
const PROBE_TIMEOUT: Duration = Duration::from_millis(150);

/// KWin 6 JavaScript snippet embedded into the binary and written to `$XDG_RUNTIME_DIR/hovervol_probe.js`.
const KWIN_PROBE_JS: &str = r#"(function() {
    var pos = workspace.cursorPos;
    var stack = workspace.stackingOrder;
    var curDesk = workspace.currentDesktop;
    var curAct = workspace.currentActivity;

    var foundPid = 0;
    var foundClass = "";
    var foundCaption = "";
    var isDesktopOrDock = false;

    for (var i = stack.length - 1; i >= 0; --i) {
        var w = stack[i];
        if (!w || w.deleted || w.minimized || w.hidden || w.osd) {
            continue;
        }
        if (w.opacity !== undefined && w.opacity <= 0) {
            continue;
        }

        if (!w.onAllDesktops && w.desktops && w.desktops.length > 0 && curDesk) {
            var onDesktop = false;
            for (var j = 0; j < w.desktops.length; ++j) {
                var d = w.desktops[j];
                if (d === curDesk || (d && curDesk && d.id !== undefined && d.id === curDesk.id)) {
                    onDesktop = true;
                    break;
                }
            }
            if (!onDesktop) {
                continue;
            }
        }

        if (w.activities && w.activities.length > 0 && curAct) {
            if (w.activities.indexOf(curAct) === -1) {
                continue;
            }
        }

        var g = w.frameGeometry;
        if (!g || g.width <= 0 || g.height <= 0) {
            continue;
        }

        if (pos.x >= g.x && pos.x < (g.x + g.width) && pos.y >= g.y && pos.y < (g.y + g.height)) {
            foundPid = (w.pid && w.pid > 0) ? Math.floor(w.pid) : 0;
            foundClass = w.resourceClass ? String(w.resourceClass) : "";
            foundCaption = w.caption ? String(w.caption) : "";
            isDesktopOrDock = Boolean(w.desktopWindow || w.dock);
            break;
        }
    }

    callDBus(
        "io.github.x7ssss.Hovervol",
        "/Hovervol",
        "io.github.x7ssss.Hovervol",
        "ReportWindow",
        foundPid,
        foundClass,
        foundCaption,
        isDesktopOrDock
    );
})();
"#;

/// Window metadata reported by the KWin 6 D-Bus probe.
#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub pid: u32,
    pub resource_class: String,
    pub caption: String,
    pub is_desktop_or_dock: bool,
}

#[derive(Debug, Clone)]
struct CachedTarget {
    epoch: u64,
    window: WindowInfo,
}

struct HovervolProbeService {
    tx: SyncSender<WindowInfo>,
    debug_mode: bool,
}

#[interface(name = "io.github.x7ssss.Hovervol")]
impl HovervolProbeService {
    #[zbus(name = "ReportWindow")]
    fn report_window(
        &self,
        pid: u32,
        resource_class: String,
        caption: String,
        is_desktop_or_dock: bool,
    ) {
        if self.debug_mode {
            println!(
                "[DEBUG] KWin D-Bus ReportWindow payload: pid={}, resource_class=\"{}\", caption=\"{}\", is_desktop_or_dock={}",
                pid, resource_class, caption, is_desktop_or_dock
            );
        }
        if let Err(e) = self.tx.try_send(WindowInfo {
            pid,
            resource_class,
            caption,
            is_desktop_or_dock,
        }) {
            if self.debug_mode {
                println!("[DEBUG] KWin ReportWindow channel send failed: {}", e);
            }
        }
    }
}

/// Resolves the window under the cursor on KDE Plasma 6 via dynamic KWin scripting over D-Bus.
pub struct KWinResolver {
    conn: Connection,
    rx: Receiver<WindowInfo>,
    script_path: PathBuf,
    cached: Option<CachedTarget>,
    debug_mode: bool,
}

impl KWinResolver {
    /// Register the session D-Bus callback service, write the probe script, and clean up stale probes.
    pub fn new(debug_mode: bool) -> AppResult<Self> {
        let script_path = probe_script_path();
        fs::write(&script_path, KWIN_PROBE_JS)?;

        let (tx, rx) = mpsc::sync_channel::<WindowInfo>(8);

        let conn = zbus::blocking::connection::Builder::session()?
            .serve_at(DBUS_OBJECT_PATH, HovervolProbeService { tx, debug_mode })?
            .name(DBUS_SERVICE_NAME)?
            .build()?;

        if debug_mode {
            println!(
                "[hovervol] Registered D-Bus service {} at {}",
                DBUS_SERVICE_NAME, DBUS_OBJECT_PATH
            );
            println!(
                "[hovervol] KWin probe script written to {}",
                script_path.display()
            );
        }

        let resolver = Self {
            conn,
            rx,
            script_path,
            cached: None,
            debug_mode,
        };

        // Clean up any stale probe script left over from a previous run/crash.
        match resolver.unload_probe_script(debug_mode) {
            Ok(true) if debug_mode => {
                println!(
                    "[hovervol] Cleaned up stale KWin script '{}'.",
                    PROBE_PLUGIN_NAME
                );
            }
            Err(e) if debug_mode => {
                println!(
                    "[hovervol] Notice: Startup KWin script cleanup skipped/failed: {}",
                    e
                );
            }
            _ => {}
        }

        Ok(resolver)
    }

    /// Borrow the active session D-Bus connection.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Resolve the window under the cursor, returning a cached entry if `epoch` matches.
    pub fn resolve_for_epoch(&mut self, epoch: u64, debug_mode: bool) -> AppResult<WindowInfo> {
        if let Some(ref cached) = self.cached {
            if cached.epoch == epoch {
                if debug_mode {
                    println!(
                        "[DEBUG] KWin cache HIT (epoch={}): PID={}, class=\"{}\", caption=\"{}\", desktop_or_dock={}",
                        epoch,
                        cached.window.pid,
                        cached.window.resource_class,
                        cached.window.caption,
                        cached.window.is_desktop_or_dock
                    );
                }
                return Ok(cached.window.clone());
            }
        }

        if debug_mode {
            println!("[DEBUG] KWin cache MISS (epoch={}) -> probing via D-Bus...", epoch);
        }
        let probe_start = if debug_mode { Some(Instant::now()) } else { None };
        let window_res = self.probe_once(debug_mode);
        if let Some(start) = probe_start {
            println!(
                "[DEBUG] KWin D-Bus probe completed in {} µs",
                start.elapsed().as_micros()
            );
        }
        let window = window_res?;
        self.cached = Some(CachedTarget {
            epoch,
            window: window.clone(),
        });
        Ok(window)
    }

    fn probe_once(&self, debug_mode: bool) -> AppResult<WindowInfo> {
        // Drain any stale callback notifications before executing a fresh probe.
        let mut drained = 0usize;
        while self.rx.try_recv().is_ok() {
            drained += 1;
        }
        if debug_mode && drained > 0 {
            println!(
                "[DEBUG] Drained {} stale KWin ReportWindow callback(s).",
                drained
            );
        }

        let path_str = self
            .script_path
            .to_str()
            .ok_or("Probe script path is not valid UTF-8")?;

        let mut script_id = self.load_probe_script(path_str, debug_mode)?;
        if script_id < 0 {
            if debug_mode {
                println!(
                    "[DEBUG] KWin loadScript returned {}; unloading stale '{}' and retrying...",
                    script_id, PROBE_PLUGIN_NAME
                );
            }
            let _ = self.unload_probe_script(debug_mode);
            script_id = self.load_probe_script(path_str, debug_mode)?;
        }
        if script_id < 0 {
            return Err(format!(
                "org.kde.kwin.Scripting.loadScript returned invalid script ID {}",
                script_id
            )
            .into());
        }

        let run_res = self.run_probe_script(script_id, debug_mode);
        let recv_res = if run_res.is_ok() {
            self.rx.recv_timeout(PROBE_TIMEOUT).map_err(|e| -> Box<dyn std::error::Error> {
                if debug_mode {
                    println!(
                        "[DEBUG] KWin ReportWindow recv_timeout ({:?}) failed: {}",
                        PROBE_TIMEOUT, e
                    );
                }
                format!("Timed out waiting for KWin ReportWindow callback: {}", e).into()
            })
        } else {
            Err(run_res.unwrap_err())
        };

        // Always unload AFTER waiting for ReportWindow (or on error) so the script is never
        // torn down before it finishes transmitting the D-Bus callback.
        let _ = self.unload_probe_script(debug_mode);

        recv_res
    }

    fn load_probe_script(&self, path_str: &str, debug_mode: bool) -> AppResult<i32> {
        // Explicit 2-string tuple `(ss)` selects `loadScript(QString filePath, QString pluginName)`.
        let call_res = self.conn.call_method(
            Some(KWIN_DESTINATION),
            KWIN_SCRIPTING_PATH,
            Some(KWIN_SCRIPTING_IFACE),
            "loadScript",
            &(path_str, PROBE_PLUGIN_NAME),
        );
        match call_res {
            Ok(reply) => {
                let body = reply.body();
                let parsed: Result<i32, _> = body.deserialize();
                if debug_mode {
                    println!(
                        "[DEBUG] KWin D-Bus loadScript(path=\"{}\", plugin=\"{}\") -> {:?} (sig={:?})",
                        path_str,
                        PROBE_PLUGIN_NAME,
                        parsed,
                        body.signature()
                    );
                }
                Ok(parsed?)
            }
            Err(e) => {
                if debug_mode {
                    println!(
                        "[DEBUG] KWin D-Bus loadScript(path=\"{}\", plugin=\"{}\") -> Err({})",
                        path_str, PROBE_PLUGIN_NAME, e
                    );
                }
                Err(Box::new(e))
            }
        }
    }

    fn call_run(&self, path: &str, debug_mode: bool) -> Result<(), zbus::Error> {
        match self.conn.call_method(
            Some(KWIN_DESTINATION),
            path,
            Some(KWIN_SCRIPT_IFACE),
            "run",
            &(),
        ) {
            Ok(reply) => {
                if debug_mode {
                    let body = reply.body();
                    println!(
                        "[DEBUG] KWin D-Bus {}.run() -> Ok (sig={:?}, bytes={})",
                        path,
                        body.signature(),
                        body.len()
                    );
                }
                Ok(())
            }
            Err(e) => {
                if debug_mode {
                    println!("[DEBUG] KWin D-Bus {}.run() -> Err({})", path, e);
                }
                Err(e)
            }
        }
    }

    fn run_probe_script(&self, script_id: i32, debug_mode: bool) -> AppResult<()> {
        let primary_path = format!("/Scripting/Script{}", script_id);
        if self.call_run(primary_path.as_str(), debug_mode).is_ok() {
            return Ok(());
        }

        let fallback_path = format!("/{}", script_id);
        self.call_run(fallback_path.as_str(), debug_mode)?;
        Ok(())
    }

    fn unload_probe_script(&self, debug_mode: bool) -> AppResult<bool> {
        let call_res = self.conn.call_method(
            Some(KWIN_DESTINATION),
            KWIN_SCRIPTING_PATH,
            Some(KWIN_SCRIPTING_IFACE),
            "unloadScript",
            &PROBE_PLUGIN_NAME,
        );
        match call_res {
            Ok(reply) => {
                let body = reply.body();
                let parsed: Result<bool, _> = body.deserialize();
                if debug_mode {
                    println!(
                        "[DEBUG] KWin D-Bus unloadScript(\"{}\") -> {:?} (sig={:?})",
                        PROBE_PLUGIN_NAME,
                        parsed,
                        body.signature()
                    );
                }
                Ok(parsed?)
            }
            Err(e) => {
                if debug_mode {
                    println!(
                        "[DEBUG] KWin D-Bus unloadScript(\"{}\") -> Err({})",
                        PROBE_PLUGIN_NAME, e
                    );
                }
                Err(Box::new(e))
            }
        }
    }
}

impl Drop for KWinResolver {
    fn drop(&mut self) {
        let _ = self.unload_probe_script(self.debug_mode);
        let _ = fs::remove_file(&self.script_path);
    }
}

fn probe_script_path() -> PathBuf {
    let base = env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    base.join("hovervol_probe.js")
}
