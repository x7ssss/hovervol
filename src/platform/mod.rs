// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

use crate::cli::CliArgs;
use crate::types::AppResult;

#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
mod linux;

/// Run the platform-specific hovervol application loop.
#[cfg(target_os = "windows")]
pub fn run(args: &CliArgs) -> AppResult<()> {
    windows::run(args)
}

/// Run the platform-specific hovervol application loop.
#[cfg(target_os = "linux")]
pub fn run(args: &CliArgs) -> AppResult<()> {
    linux::run(args)
}

/// Fallback entrypoint on unsupported platforms.
#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn run(_args: &CliArgs) -> AppResult<()> {
    Err("Unsupported platform".into())
}
