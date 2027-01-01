//! The rules of BR-07. The names are put together from parts, so that the search does not find
//! them in its own files.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::allowed::Purpose;

pub const APIS: [&str; 8] = [
    concat!("Create", "File"),
    concat!("Create", "File2"),
    concat!("NtCreate", "File"),
    concat!("NtOpen", "File"),
    concat!("DeviceIo", "Control"),
    concat!("CreateVirtual", "Disk"),
    concat!("OpenVirtual", "Disk"),
    concat!("AttachVirtual", "Disk"),
];

/// How the name of every control code starts. One function sends them all, so whoever uses it is
/// found by the code.
pub const CONTROL_CODES: [&str; 2] = [concat!("IOCTL", "_"), concat!("FSCTL", "_")];

/// The text as it stands in a raw string, and what is reported for it. It is also looked for with
/// each backslash escaped, and with slashes instead.
pub const DEVICE_PATHS: [(&str, &str); 5] = [
    (concat!(r"\\", r".\"), "device path"),
    (concat!(r"\\", r"?\Volume"), "volume path"),
    (concat!(r"\\", r"?\Harddisk"), "partition path"),
    (concat!("GLOBAL", "ROOT"), "object manager path"),
    (concat!("Physical", "Drive"), "disk name"),
];

/// Reported for this start of a path with a drive letter and a colon after it.
pub const DRIVE_PATH: &str = "drive path";
pub const VERBATIM: &str = concat!(r"\\", r"?\");

pub const WRITE_REQUESTS: [&str; 6] = [
    concat!("GENERIC_", "WRITE"),
    concat!("GENERIC_", "ALL"),
    concat!("FILE_WRITE", "_DATA"),
    concat!("write", "(true)"),
    concat!(".write", "("),
    concat!("append", "(true)"),
];

/// What a file that only reads may ask for with this call, as it stands between the parentheses.
pub const ACCESS_MODE: &str = concat!("access", "_mode(");
const HARMLESS_ACCESS: [&str; 2] = ["0", "FILE_READ_DATA"];

/// What takes a disk offline or brings it online: the functions, and what they send to Windows.
pub const OFFLINE: [&str; 3] = [
    concat!("take", "_offline"),
    concat!("bring", "_online"),
    concat!("SET_DISK", "_ATTRIBUTES"),
];

/// What deletes a snapshot for a test: the function of VSS, those of the shim and of its crate, and
/// the feature without which neither exists.
pub const DELETION: [&str; 3] = [
    concat!("Delete", "Snapshots"),
    concat!("vss_delete", "_snapshot"),
    concat!("delete", "-snapshots"),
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

/// The word alone has too many meanings.
pub const FORMAT_COMMANDS: [&str; 2] = [
    concat!("Command::new(\"", "format\")"),
    concat!("join(\"", "format\")"),
];

/// Commands of PowerShell that change a disk. One that starts with a dash has any verb before it.
pub const CMDLETS: [&str; 6] = [
    concat!("Clear", "-Disk"),
    concat!("Initialize", "-Disk"),
    concat!("Set", "-Disk"),
    concat!("Format", "-Volume"),
    concat!("-Parti", "tion"),
    concat!("-Disk", "Image"),
];

pub const START: &str = concat!("Command", "::new");

/// In a file that only mentions programs, a name before one of these words is the subject of a
/// message, not a command line.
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
    use Purpose::{Deletion, Guard, Harness, Mention, Offline, Read, RefusalTest, Script};

    let mut found = Vec::new();
    if matches!(purpose, None | Some(Deletion | Mention | Script)) {
        found.extend(APIS.into_iter().filter(|api| names_api(line, api)));
        let codes = CONTROL_CODES.into_iter();
        found.extend(codes.filter(|code| line.contains(code)));
    }
    if matches!(purpose, None | Some(Deletion | Mention)) {
        found.extend(device_paths(line));
    }
    if matches!(purpose, Some(Read | RefusalTest | Offline | Script)) {
        found.extend(write_requests(line));
    }
    if !matches!(purpose, Some(Guard | Offline)) {
        let names = OFFLINE.into_iter();
        found.extend(names.filter(|name| changes_online(line, name)));
    }
    if purpose != Some(Deletion) {
        found.extend(DELETION.into_iter().filter(|name| line.contains(name)));
    }
    if purpose == Some(Script) && line.contains(START) {
        found.push(START);
    }
    let is_comment = file.ends_with(".rs") && line.trim_start().starts_with("//");
    if !matches!(purpose, Some(Harness | Script)) && !is_comment {
        found.extend(commands(line, purpose == Some(Mention)));
    }
    found
}

fn device_paths(line: &str) -> Vec<&'static str> {
    let lower = line.to_ascii_lowercase();
    let paths = DEVICE_PATHS.into_iter();
    let mut found: Vec<_> = paths
        .filter(|(text, _)| after_path(&lower, text).next().is_some())
        .map(|(_, what)| what)
        .collect();
    let has_letter = |rest: &str| matches!(rest.as_bytes(), [b'a'..=b'z', b':', ..]);
    if after_path(&lower, VERBATIM).any(has_letter) {
        found.push(DRIVE_PATH);
    }
    found
}

fn write_requests(line: &str) -> Vec<&'static str> {
    let requests = WRITE_REQUESTS.into_iter();
    let mut found: Vec<_> = requests.filter(|request| line.contains(request)).collect();
    // One whose end is on another line is reported too.
    let is_harmless = |argument: &str| {
        let argument = argument
            .split_once(')')
            .map(|(argument, _)| argument.trim());
        argument.is_some_and(|argument| HARMLESS_ACCESS.contains(&argument))
    };
    if !line.split(ACCESS_MODE).skip(1).all(is_harmless) {
        found.push(ACCESS_MODE);
    }
    found
}

/// The programs and commands that `line` names. If it only mentions programs, one is reported only
/// where a command line can start.
fn commands(line: &str, only_mentions: bool) -> Vec<&'static str> {
    let lower = line.to_ascii_lowercase();
    let is_named = |program: &&str| match only_mentions {
        true => runs_program(&lower, program),
        false => has_word(&lower, program),
    };
    let mut found: Vec<_> = PROGRAMS.into_iter().filter(is_named).collect();
    found.extend(FORMAT_COMMANDS.into_iter().filter(|it| line.contains(it)));
    let cmdlets = CMDLETS.into_iter();
    found.extend(cmdlets.filter(|cmdlet| names_cmdlet(&lower, &cmdlet.to_ascii_lowercase())));
    found
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn has_word(line: &str, word: &str) -> bool {
    line.match_indices(word).any(|(at, _)| {
        !line[..at].ends_with(is_word) && !line[at + word.len()..].starts_with(is_word)
    })
}

/// Whether the lower-case `line` has the command. More can follow its name, as in the command for
/// the access path of a partition.
fn names_cmdlet(line: &str, cmdlet: &str) -> bool {
    let has_verb = |before: &str| before.ends_with(|c: char| c.is_ascii_alphabetic());
    line.match_indices(cmdlet)
        .any(|(at, _)| has_verb(&line[..at]) == cmdlet.starts_with('-'))
}

/// Whether `line` has `name`, except as a method. Only a disk that the guard authorised has a
/// method of this name.
fn changes_online(line: &str, name: &str) -> bool {
    line.match_indices(name).any(|(at, _)| {
        let rest = &line[at + name.len()..];
        let is_method = rest.starts_with("(&self") || rest.starts_with("(&mut self");
        !line[..at].ends_with('.') && !is_method
    })
}

/// Whether `line` has `api` as a whole name, also in its `A` or `W` form.
fn names_api(line: &str, api: &str) -> bool {
    line.match_indices(api).any(|(at, _)| {
        let rest = &line[at + api.len()..];
        let rest = rest.strip_prefix(['A', 'W']).unwrap_or(rest);
        !line[..at].ends_with(is_word) && !rest.starts_with(is_word)
    })
}

/// What follows `text` in the lower-case `line`, wherever it is: raw, escaped or with slashes.
/// Windows does not distinguish case.
fn after_path<'a>(line: &'a str, text: &str) -> impl Iterator<Item = &'a str> {
    let text = text.to_ascii_lowercase();
    let forms = [text.replace('\\', "\\\\"), text.replace('\\', "/"), text];
    forms.into_iter().flat_map(move |form| {
        let ends = line.match_indices(&form).map(|(at, _)| at + form.len());
        ends.map(|end| &line[end..]).collect::<Vec<_>>()
    })
}

/// Whether the lower-case `line` has text that is the name of `program` or starts with it as a
/// command, or a path that ends in it.
fn runs_program(line: &str, program: &str) -> bool {
    line.match_indices(program)
        .any(|(at, _)| starts_command(&line[..at]) && ends_name(&line[at + program.len()..]))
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
