// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() == "windows" {
        let mut res = winres::WindowsResource::new();
        res.set_icon("resources/hovervol.ico");
        res.compile().unwrap();
    }
}
