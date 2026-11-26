//! The `escadre` command.
#![forbid(unsafe_code)]

mod api;
mod cli;
mod color;
mod doctor;
mod import;
mod init;
mod mask;
mod owners;
mod paths;
mod prompt;
mod providers;
mod report;
mod run;
mod setup;
mod state;

use std::process::ExitCode;

fn main() -> ExitCode {
    // Return instead of calling `process::exit`, so providers get dropped and plugin processes stop.
    ExitCode::from(run::main(std::env::args_os()))
}
