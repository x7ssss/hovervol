// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

#![cfg_attr(windows, windows_subsystem = "windows")]

mod cli;
mod config;
mod platform;
mod types;

use cli::CliArgs;
use types::AppResult;

fn main() -> AppResult<()> {
    let args = CliArgs::parse();
    platform::run(&args)
}
