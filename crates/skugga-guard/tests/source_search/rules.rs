//! The rules of BR-07. The names are put together from parts, so that the search does not find
//! them in its own files.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::allowed::Purpose;

pub const APIS: [&str; 6] = [
    concat!("Create", "File"),
    concat!("Create", "File2"),
    concat!("NtCreate", "File"),
    concat!("DeviceIo", "Control"),
    concat!("CreateVirtual", "Disk"),
    concat!("AttachVirtual", "Disk"),
];

/// The text as it stands in a raw string, and what is reported for it. It is also looked for with
/// each backslash escaped.
pub const DEVICE_PATHS: [(&str, &str); 4] = [
    (concat!(r"\\", r".\"), "device path"),
    (concat!(r"\\", r"?\Volume"), "volume path"),
    (concat!("GLOBAL", "ROOT"), "object manager path"),
    (concat!("Physical", "Drive"), "disk name"),
];

pub const WRITE_REQUESTS: [&str; 5] = [
    concat!("GENERIC_", "WRITE"),
    concat!("GENERIC_", "ALL"),
    concat!("FILE_WRITE", "_DATA"),
    concat!("write", "(true)"),
    concat!("append", "(true)"),
];

/// The programs of BR-06.
pub const PROGRAMS: [&str; 9] = [
    concat!("disk", "part"),
    concat!("format", ".com"),
    concat!("fs", "util"),
    concat!("vss", "admin"),
    concat!("manage", "-bde"),
    concat!("chk", "dsk"),
    concat!("mount", "vol"),
    concat!("power", "shell"),
    concat!("pw", "sh"),
];

pub const FORMAT_COMMAND: &str = concat!("Command::new(\"", "format\")");

/// A program name before one of these words is the subject of a message, not a command line.
const STATEMENT_WORDS: [&str; 2] = ["is", "underway"];

pub const SECOND_GUARD: &str = "second guard file";
pub const MISSING: &str = "listed file does not exist";

/// Line 1 stands for a file as a whole.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    file: String,
    line: usize,
    what: &'static str,
}

impl Finding {
    pub fn new(file: &str, line: usize, what: &'static str) -> Self {
        Self {
            file: file.to_owned(),
            line,
            what,
        }
    }
}

/// Searches every file that git knows below `root`, except `*.md`. The findings are sorted.
pub fn search(root: &Path, allowed: &[(&str, Purpose)]) -> Vec<Finding> {
    let files = known_files(root);
    let mut findings = check_list(&files, allowed);
    for file in files.iter().filter(|file| !file.ends_with(".md")) {
        let listed = allowed.iter().find(|(name, _)| name == file);
        let purpose = listed.map(|&(_, purpose)| purpose);
        let bytes = fs::read(root.join(file)).unwrap_or_else(|error| panic!("{file}: {error}"));
        for (number, line) in (1..).zip(String::from_utf8_lossy(&bytes).lines()) {
            let found = check_line(file, purpose, line);
            findings.extend(
                found
                    .into_iter()
                    .map(|what| Finding::new(file, number, what)),
            );
        }
    }
    findings.sort();
    findings.dedup();
    findings
}

fn known_files(root: &Path) -> Vec<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let names = String::from_utf8(output.stdout).unwrap();
    names.split_terminator('\0').map(str::to_owned).collect()
}

/// What is wrong with the list itself.
fn check_list(files: &[String], allowed: &[(&str, Purpose)]) -> Vec<Finding> {
    let missing = allowed
        .iter()
        .filter(|(name, _)| !files.iter().any(|file| file == name))
        .map(|(name, _)| Finding::new(name, 1, MISSING));
    let further_guards = allowed
        .iter()
        .filter(|(_, purpose)| *purpose == Purpose::Guard)
        .skip(1)
        .map(|(name, _)| Finding::new(name, 1, SECOND_GUARD));
    missing.chain(further_guards).collect()
}

fn check_line(file: &str, purpose: Option<Purpose>, line: &str) -> Vec<&'static str> {
    let mut found = Vec::new();
    if purpose.is_none() {
        found.extend(APIS.into_iter().filter(|api| names_api(line, api)));
        let lower = line.to_ascii_lowercase();
        let paths = DEVICE_PATHS.into_iter();
        let paths = paths.filter(|(text, _)| names_path(&lower, text));
        found.extend(paths.map(|(_, what)| what));
    }
    if matches!(purpose, Some(Purpose::Read | Purpose::RefusalTest)) {
        let requests = WRITE_REQUESTS.into_iter();
        found.extend(requests.filter(|request| line.contains(request)));
    }
    if purpose != Some(Purpose::Harness) {
        let comment = file.ends_with(".rs") && line.trim_start().starts_with("//");
        let programs = PROGRAMS.into_iter();
        found.extend(programs.filter(|program| !comment && runs_program(line, program)));
        found.extend(line.contains(FORMAT_COMMAND).then_some(FORMAT_COMMAND));
    }
    found
}

/// Whether `line` has `api` as a whole name, also in its `A` or `W` form.
fn names_api(line: &str, api: &str) -> bool {
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    line.match_indices(api).any(|(at, _)| {
        let rest = &line[at + api.len()..];
        let rest = rest.strip_prefix(['A', 'W']).unwrap_or(rest);
        !line[..at].ends_with(is_name) && !rest.starts_with(is_name)
    })
}

/// Whether the lower-case `line` has `text`, raw or escaped. Windows does not distinguish case.
fn names_path(line: &str, text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    line.contains(&text) || line.contains(&text.replace('\\', "\\\\"))
}

/// Whether `line` has text that is the name of `program` or starts with it as a command, or a path
/// that ends in it.
fn runs_program(line: &str, program: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower
        .match_indices(program)
        .any(|(at, _)| starts_command(&lower[..at]) && ends_name(&lower[at + program.len()..]))
}

/// Whether a command or the last part of a path can start after `before`: in quotes, in a path, or
/// unquoted as in a script or a workflow.
fn starts_command(before: &str) -> bool {
    let unquoted = before.trim_end();
    before.ends_with(['"', '\'', '/', '\\'])
        || unquoted.is_empty()
        || unquoted.ends_with("run:")
        || unquoted.trim_start() == "-"
        || unquoted.ends_with(['|', ';', '&'])
}

fn ends_name(after: &str) -> bool {
    let after = after.strip_prefix(".exe").unwrap_or(after);
    if !after.starts_with(char::is_whitespace) {
        return after.is_empty() || after.starts_with(['"', '\'', '\\', '|', ';', '&']);
    }
    let word = after
        .trim_start()
        .split(|c: char| !c.is_alphabetic())
        .next();
    !word.is_some_and(|word| STATEMENT_WORDS.contains(&word))
}
