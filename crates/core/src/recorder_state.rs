//! Recording lifecycle. Hotkeys, the tray menu and the CLI all feed the same commands through `step`.
//! Stopping is synchronous: the stop effect returns once the file is saved, so there is no stopping state.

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
    Start {
        session: u32,
        mode: Mode,
    },
    /// Stops the recording and waits until its file is saved, then exits when `exit`.
    Stop {
        session: u32,
        exit: bool,
    },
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
        (State::Recording { session, mode }, Command::Toggle(m)) if m == mode => {
            (State::Idle, Effect::Stop { session, exit: false })
        }
        (State::Recording { session, .. }, Command::Quit) => (State::Idle, Effect::Stop { session, exit: true }),
        (State::Idle, Command::Quit) => (State::Idle, Effect::Exit),
        (State::Recording { session, .. }, Command::Ended { session: s }) if s == session => {
            (State::Idle, Effect::None)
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
            (
                rec,
                Toggle(Desktop),
                State::Idle,
                Effect::Stop {
                    session: 1,
                    exit: false,
                },
            ),
            // Other modes' hotkeys are ignored while recording.
            (rec, Toggle(Window), rec, Effect::None),
            // Quitting while recording saves first.
            (rec, Quit, State::Idle, Effect::Stop { session: 1, exit: true }),
            (State::Idle, Quit, State::Idle, Effect::Exit),
            // Window closed or disk low ends the session; a stale session id is ignored.
            (rec, Ended { session: 1 }, State::Idle, Effect::None),
            (rec, Ended { session: 0 }, rec, Effect::None),
            (State::Idle, Ended { session: 1 }, State::Idle, Effect::None),
        ];
        for (state, command, next, effect) in cases {
            assert_eq!(step(state, command, 1), (next, effect), "{state:?} + {command:?}");
        }
    }
}
