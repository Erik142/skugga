//! Asks a GitHub Windows runner the questions Q1 to Q9 of T-63.
//!
//! `run` prints one line `RESULT Q<n> <verdict> | <facts>` per question, and `DETAIL Q<n>` lines
//! on the way. Errors are printed as `<OS error code>(<ErrorKind>)`. Each question is a process
//! of its own with a time limit, so that one that crashes or hangs does not stop the others.

mod holder;
mod place;
mod programs;
mod questions;
mod report;
mod vhdx;
mod win;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use questions::QUESTIONS;
use report::Facts;

fn main() -> ExitCode {
    // Formats a disk image and changes shares, so never on a machine that somebody uses.
    let is = |name: &str, value: &str| env::var(name).is_ok_and(|it| it == value);
    if !is("GITHUB_ACTIONS", "true") || !is("RUNNER_ENVIRONMENT", "github-hosted") {
        eprintln!("this runs only on a GitHub-hosted runner");
        return ExitCode::FAILURE;
    }
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let succeeded = match args[..] {
        ["run", ref ids @ ..] => run(ids),
        ["cleanup"] => clean(),
        ["question", id] => answer(id),
        ["hold", kind, path] => holder::hold(kind, Path::new(path)),
        _ => false,
    };
    if succeeded {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Fails if a question has no answer or something is left behind. An answer that is bad for the
/// plan is still an answer. Without `ids`, all questions are asked.
fn run(ids: &[&str]) -> bool {
    for (program, args) in [
        ("cmd", &["/c", "ver"][..]),
        ("fsutil", &["fsinfo", "volumeinfo", "C:\\"]),
        ("net", &["start", "LanmanServer"]),
    ] {
        println!(
            "INFO {program} {args:?}: {:?}",
            programs::run(program, args)
        );
    }
    let mut complete = clean();
    let chosen = |id: &str| ids.is_empty() || ids.contains(&id);
    for (id, limit, _) in QUESTIONS.iter().filter(|(id, ..)| chosen(id)) {
        let result = ask(id, *limit);
        println!("{result}");
        add_to_summary(&result);
        complete &= !result.contains(" UNANSWERED");
        complete &= clean();
    }
    complete
}

fn clean() -> bool {
    let problems = place::cleanup();
    for problem in &problems {
        println!("CLEANUP FAILED: {problem}");
    }
    problems.is_empty()
}

fn add_to_summary(line: &str) {
    let Some(path) = env::var_os("GITHUB_STEP_SUMMARY") else {
        return;
    };
    let file = fs::OpenOptions::new().append(true).create(true).open(path);
    // The log has the line as well.
    let _ = file.and_then(|mut file| writeln!(file, "    {line}"));
}

/// Runs one question as a child process, passes its details on, and returns its result line.
fn ask(id: &str, limit: Duration) -> String {
    let program = env::current_exe().expect("the path of this program");
    let mut child = Command::new(program)
        .args(["question", id])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .expect("this program starts");
    let output = BufReader::new(child.stdout.take().expect("piped"));
    let (sender, lines) = mpsc::channel();
    thread::spawn(move || {
        let lines = output.lines().map_while(Result::ok);
        lines.for_each(|line| drop(sender.send(line)));
    });
    let deadline = Instant::now() + limit;
    while let Ok(line) = lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if line.starts_with("RESULT ") {
            // Whatever it still does is not worth waiting for long.
            programs::wait(&mut child, Duration::from_secs(20));
            return line;
        }
        println!("DETAIL {id} {line}");
    }
    let status = programs::wait(&mut child, Duration::from_secs(1));
    let status = status.map_or("time limit".to_owned(), |it| it.to_string());
    format!("RESULT {id} UNANSWERED | ended early: {status}, see DETAIL {id}")
}

fn answer(id: &str) -> bool {
    let Some((_, _, question)) = QUESTIONS.iter().find(|(name, ..)| *name == id) else {
        return false;
    };
    let mut facts = Facts::default();
    let directory = place::root().join(id);
    let created = report::say("work directory", fs::create_dir_all(&directory));
    let verdict = created.and_then(|()| question(&directory, &mut facts));
    let verdict = verdict.unwrap_or_else(|error| format!("UNANSWERED ({error})"));
    println!("RESULT {id} {verdict} | {facts}");
    true
}
