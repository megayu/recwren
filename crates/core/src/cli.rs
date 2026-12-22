//! Command-line contract (CLI v1). The command table below is the single source for parsing and help.

use crate::recorder_state::Mode;

pub mod exit {
    pub const OK: i32 = 0;
    pub const FAILURE: i32 = 1;
    pub const USAGE: i32 = 2;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// No command: run as the resident tray program.
    Tray,
    Help,
    Version,
    CheckHotkeys,
    Record(Mode),
}

pub struct CommandSpec {
    pub name: &'static str,
    pub command: Command,
    pub summary: &'static str,
}

pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "check-hotkeys",
        command: Command::CheckHotkeys,
        summary: "Try to register the recording hotkeys and report which ones are taken. Exit code 1 if any is taken.",
    },
    CommandSpec {
        name: "record",
        command: Command::Record(Mode::Desktop),
        summary: "record desktop --seconds <n>: record the monitor under the cursor for n seconds and save an MP4.",
    },
    CommandSpec {
        name: "help",
        command: Command::Help,
        summary: "Show this help.",
    },
    CommandSpec {
        name: "version",
        command: Command::Version,
        summary: "Print the version.",
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invocation {
    pub command: Command,
    /// Settings file to use instead of `recwren.ini` next to the exe.
    pub config: Option<String>,
    pub json: bool,
    /// Required by `record`, rejected otherwise.
    pub seconds: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliError {
    UnknownCommand(String),
    UnknownOption(String),
    MissingValue(&'static str),
    Repeated(String),
    InvalidValue(&'static str, String),
    Missing(&'static str),
    NotAllowed(&'static str),
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CliError::UnknownCommand(c) => write!(f, "unknown command '{c}'"),
            CliError::UnknownOption(o) => write!(f, "unknown option '{o}'"),
            CliError::MissingValue(o) => write!(f, "option '{o}' needs a value"),
            CliError::Repeated(a) => write!(f, "'{a}' given more than once"),
            CliError::InvalidValue(o, v) => write!(f, "invalid value '{v}' for '{o}'"),
            CliError::Missing(o) => write!(f, "'{o}' is required"),
            CliError::NotAllowed(o) => write!(f, "'{o}' is only valid with 'record'"),
        }
    }
}

pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Invocation, CliError> {
    let mut command = None;
    let mut config = None;
    let mut json = false;
    let mut seconds = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                let value = args.next().ok_or(CliError::MissingValue("--config"))?;
                if config.replace(value).is_some() {
                    return Err(CliError::Repeated(arg));
                }
            }
            "--json" => json = true,
            "--seconds" => {
                let value = args.next().ok_or(CliError::MissingValue("--seconds"))?;
                let n = value
                    .parse()
                    .ok()
                    .filter(|n| (1..=86_400).contains(n))
                    .ok_or_else(|| CliError::InvalidValue("--seconds", value.clone()))?;
                if seconds.replace(n).is_some() {
                    return Err(CliError::Repeated(arg));
                }
            }
            "--help" | "-h" | "/?" => set_command(&mut command, Command::Help, &arg)?,
            "--version" => set_command(&mut command, Command::Version, &arg)?,
            a if a.starts_with('-') => return Err(CliError::UnknownOption(arg)),
            name => {
                let spec = COMMANDS
                    .iter()
                    .find(|c| c.name == name)
                    .ok_or_else(|| CliError::UnknownCommand(arg.clone()))?;
                let command_value = match spec.command {
                    Command::Record(_) => {
                        let mode = args.next().ok_or(CliError::MissingValue("record"))?;
                        Command::Record(match mode.as_str() {
                            "desktop" => Mode::Desktop,
                            "window" => Mode::Window,
                            "region" => Mode::Region,
                            _ => return Err(CliError::InvalidValue("record", mode)),
                        })
                    }
                    c => c,
                };
                set_command(&mut command, command_value, &arg)?;
            }
        }
    }
    let command = command.unwrap_or(Command::Tray);
    match (command, seconds) {
        (Command::Record(_), None) => return Err(CliError::Missing("--seconds")),
        (Command::Record(_), Some(_)) | (_, None) => {}
        (_, Some(_)) => return Err(CliError::NotAllowed("--seconds")),
    }
    Ok(Invocation {
        command,
        config,
        json,
        seconds,
    })
}

fn set_command(slot: &mut Option<Command>, command: Command, arg: &str) -> Result<(), CliError> {
    if slot.replace(command).is_some() {
        return Err(CliError::Repeated(arg.to_string()));
    }
    Ok(())
}

pub fn help() -> String {
    let mut text = String::from(
        "Usage: recwren [command] [--config <file>] [--json]\n\nWithout a command, Recwren starts in the system tray.\n\nCommands:\n",
    );
    let width = COMMANDS.iter().map(|c| c.name.len()).max().unwrap_or(0);
    for c in COMMANDS {
        text.push_str(&format!("  {:width$}  {}\n", c.name, c.summary));
    }
    text.push_str(
        "\nOptions:\n  --config <file>  Use this settings file instead of recwren.ini next to the exe\n  --json           Print the result as JSON\n  --seconds <n>    Recording length for record, 1 to 86400\n",
    );
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Invocation, CliError> {
        parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn parses_v1_contract() {
        let inv = |command, config: Option<&str>, json| Invocation {
            command,
            config: config.map(str::to_string),
            json,
            seconds: None,
        };
        assert_eq!(run(&[]), Ok(inv(Command::Tray, None, false)));
        assert_eq!(
            run(&["--config", "a.ini"]),
            Ok(inv(Command::Tray, Some("a.ini"), false))
        );
        assert_eq!(
            run(&["check-hotkeys", "--json", "--config", "b.ini"]),
            Ok(inv(Command::CheckHotkeys, Some("b.ini"), true))
        );
        assert_eq!(run(&["--help"]), Ok(inv(Command::Help, None, false)));
        assert_eq!(run(&["--version"]), Ok(inv(Command::Version, None, false)));
        assert_eq!(run(&["record-all"]), Err(CliError::UnknownCommand("record-all".into())));
        assert_eq!(run(&["--fast"]), Err(CliError::UnknownOption("--fast".into())));
        assert_eq!(run(&["--config"]), Err(CliError::MissingValue("--config")));
        assert_eq!(run(&["help", "version"]), Err(CliError::Repeated("version".into())));
        assert_eq!(
            run(&["record", "desktop", "--seconds", "3", "--json"]),
            Ok(Invocation {
                seconds: Some(3),
                ..inv(Command::Record(Mode::Desktop), None, true)
            })
        );
        assert_eq!(run(&["record", "desktop"]), Err(CliError::Missing("--seconds")));
        assert_eq!(
            run(&["record", "screen", "--seconds", "3"]),
            Err(CliError::InvalidValue("record", "screen".into()))
        );
        assert_eq!(
            run(&["record", "desktop", "--seconds", "0"]),
            Err(CliError::InvalidValue("--seconds", "0".into()))
        );
        assert_eq!(
            run(&["version", "--seconds", "3"]),
            Err(CliError::NotAllowed("--seconds"))
        );
        for c in COMMANDS {
            assert!(help().contains(c.name));
        }
    }
}
