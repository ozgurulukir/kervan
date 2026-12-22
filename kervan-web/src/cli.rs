//! CLI parsing for `kervan-web`, following the daemon's manual arg convention.
//!
//! No argument crate is used: the daemon parses its own slice of `args`, and
//! this gateway only owns two flags.

use kervan_core::cli_args::{take_value_flag, ValueOutcome};
use std::fmt;

pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 8080;
pub const USAGE: &str = "Usage: kervan-web [--host <addr>] [--port <u16>] [--help]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Run(Options),
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    MissingValue(&'static str),
    InvalidPort(String),
    UnknownArgument(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingValue(flag) => write!(f, "{flag} requires a value"),
            Self::InvalidPort(value) => {
                write!(
                    f,
                    "invalid --port '{value}': expected a number in 0..=65535"
                )
            }
            Self::UnknownArgument(arg) => write!(f, "unknown argument: {arg}"),
        }
    }
}

impl std::error::Error for ParseError {}

/// Parses `--host`/`--port` in both `--flag value` and `--flag=value` forms.
/// Unknown flags are refused rather than ignored: a typo'd bind flag must not
/// silently expose the gateway on the default interface.
pub fn parse(args: &[String]) -> Result<Action, ParseError> {
    let mut options = Options {
        host: DEFAULT_HOST.to_owned(),
        port: DEFAULT_PORT,
    };
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg == "--help" || arg == "-h" {
            return Ok(Action::Help);
        }
        if let Some((outcome, consumed)) = take_value_flag(args, index, "--host") {
            index += consumed;
            options.host = match outcome {
                ValueOutcome::Found(value) => value.to_owned(),
                ValueOutcome::Empty | ValueOutcome::Missing => {
                    return Err(ParseError::MissingValue("--host"));
                }
            };
            continue;
        }
        if let Some((outcome, consumed)) = take_value_flag(args, index, "--port") {
            index += consumed;
            let value = match outcome {
                ValueOutcome::Found(value) => value,
                ValueOutcome::Empty | ValueOutcome::Missing => {
                    return Err(ParseError::MissingValue("--port"));
                }
            };
            options.port = value
                .parse()
                .map_err(|_| ParseError::InvalidPort(value.to_owned()))?;
            continue;
        }
        return Err(ParseError::UnknownArgument(arg.to_owned()));
    }
    Ok(Action::Run(options))
}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
