#![windows_subsystem = "windows"]

mod platform;

use recwren_core::cli::{self, Command, exit};

fn main() {
    let args = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned());
    let code = match cli::parse(args) {
        Ok(inv) => match inv.command {
            Command::Tray => platform::tray::run(),
            Command::Help => {
                platform::console::attach();
                print!("{}", cli::help());
                exit::OK
            }
            Command::Version => {
                platform::console::attach();
                println!("recwren {}", env!("CARGO_PKG_VERSION"));
                exit::OK
            }
            Command::CheckHotkeys => {
                platform::console::attach();
                platform::hotkey::check(inv.json)
            }
        },
        Err(e) => {
            platform::console::attach();
            eprintln!("recwren: {e}\n\n{}", cli::help());
            exit::USAGE
        }
    };
    std::process::exit(code);
}
