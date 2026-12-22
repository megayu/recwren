//! Recording lifecycle. Hotkeys, the tray menu and the CLI all feed the same commands through `step`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Desktop,
    Window,
    Region,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Recording { session: u32, mode: Mode },
    Stopping { session: u32, quit_after: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// The hotkey of `mode` was pressed: start, or stop when that mode is recording.
    Toggle(Mode),
    Quit,
    /// The recorder of `session` finished on its own (saved, failed, window closed, disk low).
    Ended {
        session: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    Start { session: u32, mode: Mode },
    Stop { session: u32 },
    Exit,
}

pub fn step(state: State, command: Command, next_session: u32) -> (State, Effect) {
    match (state, command) {
        (State::Idle, Command::Toggle(mode)) => (
            State::Recording {
                session: next_session,
                mode,
            },
            Effect::Start {
                session: next_session,
                mode,
            },
        ),
        (State::Recording { session, mode }, Command::Toggle(m)) if m == mode => (
            State::Stopping {
                session,
                quit_after: false,
            },
            Effect::Stop { session },
        ),
        (State::Recording { session, .. }, Command::Quit) => (
            State::Stopping {
                session,
                quit_after: true,
            },
            Effect::Stop { session },
        ),
        (State::Stopping { session, .. }, Command::Quit) => (
            State::Stopping {
                session,
                quit_after: true,
            },
            Effect::None,
        ),
        (State::Idle, Command::Quit) => (State::Idle, Effect::Exit),
        (State::Recording { session, .. }, Command::Ended { session: s }) if s == session => {
            (State::Idle, Effect::None)
        }
        (State::Stopping { session, quit_after }, Command::Ended { session: s }) if s == session => {
            (State::Idle, if quit_after { Effect::Exit } else { Effect::None })
        }
        _ => (state, Effect::None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Command::*;
    use Mode::*;

    #[test]
    fn transitions() {
        let rec = State::Recording {
            session: 1,
            mode: Desktop,
        };
        let stopping = State::Stopping {
            session: 1,
            quit_after: false,
        };
        let quitting = State::Stopping {
            session: 1,
            quit_after: true,
        };
        let cases = [
            (
                State::Idle,
                Toggle(Desktop),
                rec,
                Effect::Start {
                    session: 1,
                    mode: Desktop,
                },
            ),
            (rec, Toggle(Desktop), stopping, Effect::Stop { session: 1 }),
            // Other modes' hotkeys are ignored while recording or stopping.
            (rec, Toggle(Window), rec, Effect::None),
            (stopping, Toggle(Desktop), stopping, Effect::None),
            // Quitting while recording saves first.
            (rec, Quit, quitting, Effect::Stop { session: 1 }),
            (stopping, Quit, quitting, Effect::None),
            (quitting, Ended { session: 1 }, State::Idle, Effect::Exit),
            (State::Idle, Quit, State::Idle, Effect::Exit),
            // Window closed or disk low ends the session; a stale session id is ignored.
            (rec, Ended { session: 1 }, State::Idle, Effect::None),
            (rec, Ended { session: 0 }, rec, Effect::None),
            (stopping, Ended { session: 1 }, State::Idle, Effect::None),
        ];
        for (state, command, next, effect) in cases {
            assert_eq!(step(state, command, 1), (next, effect), "{state:?} + {command:?}");
        }
    }
}
