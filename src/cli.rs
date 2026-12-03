// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

/// Parsed command-line arguments for hovervol.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CliArgs {
    /// Enable live console diagnostics and latency logging.
    pub debug: bool,
}

impl CliArgs {
    /// Parse CLI flags from the current process arguments.
    pub fn parse() -> Self {
        Self::from_args(std::env::args().skip(1))
    }

    /// Parse CLI flags from an arbitrary argument iterator.
    pub fn from_args<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let debug = args.into_iter().any(|arg| {
            let arg = arg.as_ref();
            arg.eq_ignore_ascii_case("--debug")
                || arg.eq_ignore_ascii_case("-d")
                || arg.eq_ignore_ascii_case("/debug")
        });

        Self { debug }
    }
}

#[cfg(test)]
mod tests {
    use super::CliArgs;

    #[test]
    fn parses_debug_flag_variants() {
        assert!(!CliArgs::from_args::<[&str; 0], &str>([]).debug);
        assert!(CliArgs::from_args(["--debug"]).debug);
        assert!(CliArgs::from_args(["--DEBUG"]).debug);
        assert!(CliArgs::from_args(["-d"]).debug);
        assert!(CliArgs::from_args(["-D"]).debug);
        assert!(CliArgs::from_args(["/debug"]).debug);
        assert!(CliArgs::from_args(["/DEBUG"]).debug);
        assert!(!CliArgs::from_args(["--other"]).debug);
    }
}
