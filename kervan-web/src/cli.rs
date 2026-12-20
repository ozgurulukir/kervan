//! CLI parsing for `kervan-web`, following the daemon's manual arg convention.
//!
//! No argument crate is used: the daemon parses its own slice of `args`, and
//! this gateway only owns two flags.

use std::fmt;

pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 8080;
pub const USAGE: &str =
    "Usage: kervan-web [--host <addr>] [--port <u16>] [--allowed-roots <csv>] [--help]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub host: String,
    pub port: u16,
    /// Comma-separated workspace roots; parsed by `workspace_roots`, the
    /// single source of truth for that flag's syntax.
    pub allowed_roots: Option<String>,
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
        allowed_roots: crate::workspace_roots::parse_allowed_roots_flag(args),
    };
    let mut index = 0;
    while index < args.len() {
        let (flag, inline) = match args[index].split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_owned())),
            None => (args[index].as_str(), None),
        };
        match flag {
            "--help" | "-h" if inline.is_none() => return Ok(Action::Help),
            "--allowed-roots" => {
                if inline.is_none() {
                    index += 1;
                    args.get(index)
                        .ok_or(ParseError::MissingValue("--allowed-roots"))?;
                }
            }
            "--host" | "--port" => {
                let value = match inline {
                    Some(value) => value,
                    None => {
                        index += 1;
                        let missing = if flag == "--host" {
                            ParseError::MissingValue("--host")
                        } else {
                            ParseError::MissingValue("--port")
                        };
                        args.get(index).ok_or(missing)?.clone()
                    }
                };
                if flag == "--host" {
                    options.host = value;
                } else {
                    options.port = value.parse().map_err(|_| ParseError::InvalidPort(value))?;
                }
            }
            _ => return Err(ParseError::UnknownArgument(args[index].clone())),
        }
        index += 1;
    }
    Ok(Action::Run(options))
}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
