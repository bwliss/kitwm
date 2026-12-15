//! Request parsing.

use thiserror::Error;

/// A parsed IPC request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// A `get` query.
    Get {
        /// Subcommand.
        sub: String,
        /// Remaining arguments.
        args: Vec<String>,
    },
    /// A `dispatch` command. `raw` preserves comma spelling for arguments.
    Dispatch {
        /// Dispatcher name.
        action: String,
        /// Comma/space separated arguments.
        args: Vec<String>,
        /// Original text after `dispatch `.
        raw: String,
    },
    /// A `watch` subscription.
    Watch {
        /// Subcommand.
        sub: String,
        /// Remaining arguments.
        args: Vec<String>,
    },
    /// A `genie` command.
    Genie {
        /// Raw argument text.
        raw: String,
    },
    /// Synthetic pointer/keyboard input requested over the user's IPC
    /// socket (`talkit input ...`). Raw command text after `input`.
    Input {
        /// Raw argument text.
        raw: String,
    },
    /// A configuration document from the Python interpreter.
    Config {
        /// JSON settings document.
        raw: String,
    },
    /// A configuration error to show as a desktop layer.
    ConfigError {
        /// JSON object with a `message` field.
        raw: String,
    },
}

/// A logical command after the verb.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Query.
    Get,
    /// Dispatch.
    Dispatch,
    /// Watch.
    Watch,
    /// Genie.
    Genie,
    /// Input injection.
    Input,
    /// Configuration.
    Config,
    /// Configuration error.
    ConfigError,
}

/// Request parse errors.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ParseError {
    /// The request was empty.
    #[error("empty request")]
    Empty,
    /// The verb was not recognised.
    #[error("unknown command: {0}")]
    UnknownCommand(String),
    /// A command had no subcommand.
    #[error("{0} needs a subcommand")]
    MissingSubcommand(&'static str),
}

impl Request {
    /// Parses one request line (without the trailing newline).
    pub fn parse(line: &str) -> Result<Self, ParseError> {
        let line = line.trim_end_matches(['\r', '\n']).trim();
        if line.is_empty() {
            return Err(ParseError::Empty);
        }

        // Mango flattens commas to spaces for matching, except `dispatch`,
        // which keeps the original text for its arguments.
        let mut fields = line.split_whitespace();
        let verb = fields.next().ok_or(ParseError::Empty)?;
        match verb {
            "get" => {
                let sub = fields
                    .next()
                    .ok_or(ParseError::MissingSubcommand("get"))?
                    .to_string();
                Ok(Self::Get {
                    sub,
                    args: fields.map(ToString::to_string).collect(),
                })
            }
            "dispatch" => {
                let rest = line.strip_prefix("dispatch").unwrap_or("").trim();
                let split = rest
                    .find(|c: char| c == ',' || c.is_whitespace())
                    .unwrap_or(rest.len());
                let action = rest[..split].trim().to_string();
                let raw = rest[split..]
                    .trim_start_matches(|c: char| c == ',' || c.is_whitespace())
                    .trim()
                    .to_string();
                let args = raw
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|part| !part.is_empty())
                    .map(ToString::to_string)
                    .collect();
                Ok(Self::Dispatch { action, args, raw })
            }
            "watch" => {
                let sub = fields
                    .next()
                    .ok_or(ParseError::MissingSubcommand("watch"))?
                    .to_string();
                Ok(Self::Watch {
                    sub,
                    args: fields.map(ToString::to_string).collect(),
                })
            }
            "genie" => Ok(Self::Genie {
                raw: line.strip_prefix("genie").unwrap_or("").trim().to_string(),
            }),
            "input" => Ok(Self::Input {
                raw: line.strip_prefix("input").unwrap_or("").trim().to_string(),
            }),
            "config" => Ok(Self::Config {
                raw: line.strip_prefix("config").unwrap_or("").trim().to_string(),
            }),
            "config-error" => Ok(Self::ConfigError {
                raw: line
                    .strip_prefix("config-error")
                    .unwrap_or("")
                    .trim()
                    .to_string(),
            }),
            other => Err(ParseError::UnknownCommand(other.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_parses_args() {
        assert_eq!(
            Request::parse("get monitor eDP-1").unwrap(),
            Request::Get {
                sub: "monitor".into(),
                args: vec!["eDP-1".into()],
            }
        );
    }

    #[test]
    fn dispatch_keeps_raw_and_splits_args() {
        assert_eq!(
            Request::parse("dispatch spawn,kitwm --version").unwrap(),
            Request::Dispatch {
                action: "spawn".into(),
                args: vec!["kitwm".into(), "--version".into()],
                raw: "kitwm --version".into(),
            }
        );
    }

    #[test]
    fn input_keeps_raw_arguments() {
        assert_eq!(
            Request::parse("input click left").unwrap(),
            Request::Input {
                raw: "click left".into(),
            }
        );
    }

    #[test]
    fn unknown_verb_is_rejected() {
        assert!(matches!(
            Request::parse("frobnicate"),
            Err(ParseError::UnknownCommand(_))
        ));
    }
}
