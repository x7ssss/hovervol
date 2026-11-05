# hovervol 🎯

[![License: GPL-3.0](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011-0078D6.svg)]()
[![Binary Size](https://img.shields.io/badge/Size-%3C500%20KB-brightgreen.svg)]()
[![Language](https://img.shields.io/badge/Built%20With-Rust-DEA584.svg)]()

A lightweight, zero-bloat Windows utility to instantly adjust any application's volume without Alt-Tabbing or opening the Windows Volume Mixer.

Hold **Alt** and roll your mouse scroll wheel over **any window or taskbar icon** to change that specific app's volume in real time. Hover over the desktop or empty taskbar space to change the Master Volume.

---

## The Problem

Windows 11 buried per-app volume controls behind multiple clicks in Settings, and third-party alternatives are often bloated Electron wrappers or heavy background services.

If you are gaming (Roblox, CS2, Steam games) and a Discord friend is screaming, or a Spotify ad blasts your ears while browsing, having to pause or Alt-Tab breaks your focus. `hovervol` solves this with an instant physical gesture.

---

## Features

- **Sub-Millisecond Response:** Dispatches volume updates directly via low-level WASAPI in ~0.35ms.
- **Microscopic Footprint:** Under 500 KB standalone executable. Idles at 0.0% CPU and ~8 MB RAM.
- **Zero Framework Bloat:** Pure native Rust and Win32. No Electron, no WebView2, no .NET runtimes.
- **Multi-Process Smart Matching:** Automatically matches audio sessions for multi-process apps like Chrome, Spotify, and Discord.
- **Windows 11 Taskbar Support:** Hover directly over running taskbar icons to control their volume without bringing the window to focus.
- **Customizable OSD HUD:** Clean on-screen pill display shows the active app name and percentage, auto-fading after 400ms.
- **Native Settings Dialog:** Right-click the system tray icon to change trigger keys, volume step percentage, or toggle Windows startup.
- **100% Offline & Private:** Zero telemetry, zero network calls, completely open-source under GPLv3.

---

## Quick Start

1. Download the latest `hovervol-v0.1.0-windows-x64.zip` from the **Releases** tab.
2. Extract the folder and run `hovervol.exe`.
3. An icon will appear in your system tray by the clock.
4. Hold **Alt** and scroll your mouse wheel over any application.

---

## Controls & Usage

| Action | Result |
| :--- | :--- |
| **Alt + Scroll Up / Down** (over app window) | Adjusts only that application's volume |
| **Alt + Scroll Up / Down** (over taskbar icon) | Adjusts the hovered app's volume |
| **Alt + Scroll Up / Down** (over empty taskbar / desktop) | Adjusts Master System Volume |
| **Double-Click Tray Icon** | Opens Settings GUI |
| **Right-Click Tray Icon** | Menu: Settings, Run on Startup, Pause, Exit |

---

## Configuration (`config.toml`)

Settings can be edited via the tray GUI or directly in `config.toml`:

```toml
trigger_key = "Alt"       # Options: "Alt", "Ctrl", "Shift", "Mouse4", "Mouse5"
step = 0.02              # 0.02 = 2% per scroll notch
show_osd = true           # Show on-screen volume pill
osd_duration_ms = 400     # OSD visibility duration before fade-out
taskbar_hover = true      # Inspect Windows 10/11 taskbar icons
fallback_to_master = true # Adjust master volume if no app audio session is found
```

---

## Diagnostics (`--debug`)

If you want to inspect what process or UI Automation element is being detected under your cursor:

```powershell
.\hovervol.exe --debug
```

This attaches a live console logging cursor coordinates, resolved HWNDs, executable names, and end-to-end execution latency in microseconds.

---

## Building From Source

Prerequisites: Rust toolchain (stable).

```powershell
git clone https://github.com/x7ssss/hovervol.git
cd hovervol
cargo build --release
```

The compiled binary will be located at `target/release/hovervol.exe`.

---

## License

This project is licensed under the GNU General Public License v3.0 (GPL-3.0-only). See [LICENSE](LICENSE) for details. Free to use, inspect, and modify. Closed-source redistribution or proprietary re-licensing is strictly forbidden.
