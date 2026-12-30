//! Asks a GitHub Windows runner the questions Q1 to Q5 of T-75.
//!
//! Each fact is a line `Q<n> | <object> | <query> | access <needed> | <answer or error>`, and
//! `ANSWER Q<n>` lines sum up what has to be compared. A refused query is an answer too, so only
//! a step that could not ask its questions fails.
//!
//! No disk is written, partitioned, formatted, taken offline or changed. The only changes are
//! images that the probe creates, attaches and detaches by the path of their file, and new
//! folders and files below `%ProgramData%`, all of them named after this run.
#![cfg_attr(not(windows), allow(dead_code))]

mod names;
#[cfg(windows)]
mod os;
mod programs;
#[cfg(windows)]
mod questions;
mod report;
mod runner;

use std::process::ExitCode;

use runner::Runner;

fn main() -> ExitCode {
    let runner = match Runner::new(|name| std::env::var(name).ok()) {
        Ok(runner) => runner,
        Err(refusal) => {
            eprintln!("{refusal}");
            return ExitCode::FAILURE;
        }
    };
    let argument = std::env::args().nth(1).unwrap_or_default();
    match answer(&runner, &argument) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            println!("FAILED {argument}: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn answer(runner: &Runner, argument: &str) -> Result<(), String> {
    match argument {
        "machine" => questions::machine::ask(runner),
        "images" => questions::images::ask(runner),
        "rights" => questions::rights::ask(runner),
        "cleanup" => questions::cleanup(runner),
        _ => Err("one of: machine, images, rights, cleanup".to_owned()),
    }
}

#[cfg(not(windows))]
fn answer(_: &Runner, _: &str) -> Result<(), String> {
    Err("this runs only on Windows".to_owned())
}
