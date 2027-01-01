//! The source search of write-guard BR-07: only the listed files may name what opens or changes
//! a disk. It reads every file that git knows, except `*.md`.

#[path = "source_search/allowed.rs"]
mod allowed;
#[path = "source_search/rules.rs"]
mod rules;

use std::fs;
use std::path::Path;
use std::process::Command;

use allowed::{ALLOWED, Purpose};
use rules::{
    ACCESS_MODE, APIS, CMDLETS, CONTROL_CODES, DELETION, DEVICE_PATHS, DRIVE_PATH, FORMAT_COMMANDS,
    Finding, MISSING, OFFLINE, PROGRAMS, SECOND_GUARD, START, VERBATIM, WRITE_REQUESTS, search,
};
use tempfile::TempDir;

/// Puts each file into a new git repository, searches it and returns what was found.
fn search_sample(files: &[(String, String)], allowed: &[(&str, Purpose)]) -> Vec<Finding> {
    let root = TempDir::new().unwrap();
    for (name, content) in files {
        fs::write(root.path().join(name), content).unwrap();
    }
    for arguments in [&["init", "--quiet"][..], &["add", "--all"]] {
        let status = Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(arguments)
            .status();
        assert!(status.unwrap().success(), "git {arguments:?}");
    }
    search(root.path(), allowed)
}

/// One violation each, in line 2 of its own file.
#[derive(Default)]
struct Sample {
    files: Vec<(String, String)>,
    allowed: Vec<(String, Purpose)>,
    expected: Vec<Finding>,
}

impl Sample {
    fn add(&mut self, file: (&str, Option<Purpose>), line: &str, what: &[&'static str]) {
        let (extension, purpose) = file;
        let name = format!("{:03}.{extension}", self.files.len());
        self.files.push((name.clone(), format!("first\n{line}\n")));
        if let Some(purpose) = purpose {
            self.allowed.push((name.clone(), purpose));
        }
        let findings = what.iter().map(|what| Finding::new(&name, 2, what));
        self.expected.extend(findings);
    }

    /// The same line in a file of each purpose.
    fn add_for(&mut self, purposes: &[Purpose], line: &str, what: &[&'static str]) {
        for purpose in purposes {
            self.add(("rs", Some(*purpose)), line, what);
        }
    }

    fn assert_reported(mut self) {
        let allowed: Vec<_> = self
            .allowed
            .iter()
            .map(|(name, purpose)| (name.as_str(), *purpose))
            .collect();
        let found = search_sample(&self.files, &allowed);
        self.expected.sort();
        assert_eq!(found, self.expected, "{:#?}", self.files);
    }
}

fn add_names_and_paths(sample: &mut Sample) {
    for api in APIS {
        sample.add(("rs", None), &format!("    {api}(path);"), &[api]);
        sample.add(("rs", None), &format!("use windows::{api}W;"), &[api]);
    }
    for code in CONTROL_CODES {
        let line = format!("request(file, {code}ANY, &[])");
        sample.add(("rs", None), &line, &[code]);
        sample.add(("rs", Some(Purpose::Script)), &line, &[code]);
        sample.add(("rs", Some(Purpose::Read)), &line, &[]);
    }
    let paths = DEVICE_PATHS.map(|(raw, what)| (format!("{raw}X"), what));
    let drives = ["C:", "d:\\"].map(|drive| (format!("{VERBATIM}{drive}"), DRIVE_PATH));
    for (raw, what) in paths.into_iter().chain(drives) {
        // As it stands in a string with escapes, and with the slashes that Windows takes too.
        let escaped = raw.replace('\\', "\\\\");
        let slashes = raw.replace('\\', "/");
        for path in [format!("r\"{raw}\""), escaped, slashes] {
            sample.add(("rs", None), &format!("open({path})"), &[what]);
        }
    }
    // A folder of a drive or a server, as Windows names it, and an address.
    for text in [format!("{VERBATIM}UNC"), "https://x/?/c:".to_owned()] {
        sample.add(("rs", None), &format!("open(r\"{text}\")"), &[]);
    }
}

fn add_write_requests(sample: &mut Sample) {
    let mut lines: Vec<_> = WRITE_REQUESTS
        .iter()
        .map(|&request| (format!("x({request});"), vec![request]))
        .collect();
    let [.., allow, call, _] = WRITE_REQUESTS;
    lines.push((format!("options.{allow};"), vec![allow, call]));
    for access in ["1 | 2", "FILE_READ_DATA | ALL", "access", "", "0 | 2"] {
        let line = format!("options.{ACCESS_MODE}{access}).open(path)");
        lines.push((line, vec![ACCESS_MODE]));
    }
    lines.push((format!("options.{ACCESS_MODE}"), vec![ACCESS_MODE]));
    let second = format!("a.{ACCESS_MODE}0); b.{ACCESS_MODE}2);");
    lines.push((second, vec![ACCESS_MODE]));

    let promises = [
        Purpose::Read,
        Purpose::RefusalTest,
        Purpose::Offline,
        Purpose::Script,
    ];
    for (line, what) in &lines {
        sample.add_for(&promises, line, what);
        // The others do not promise not to write.
        sample.add(("rs", None), line, &[]);
        sample.add(("rs", Some(Purpose::Harness)), line, &[]);
    }
    for access in ["0", "FILE_READ_DATA"] {
        let line = format!("options.{ACCESS_MODE}{access}).open(path)");
        sample.add(("rs", Some(Purpose::Read)), &line, &[]);
    }
}

fn add_offline(sample: &mut Sample) {
    let [take, bring, set] = OFFLINE;
    let code = format!("{}DISK_{set}", CONTROL_CODES[0]);
    for (line, what) in [
        (format!("disk::{take}(&file)?;"), take),
        (format!("use skugga_os::offline::{take};"), take),
        (format!("disk::{bring}(&file)?;"), bring),
        (format!("use skugga_os::offline::{bring};"), bring),
        (format!("size_of::<{set}>()"), set),
        (format!("request(disk, {code}, &input)"), set),
    ] {
        let others = [Purpose::Read, Purpose::RefusalTest, Purpose::Harness];
        sample.add_for(&others, &line, &[what]);
        sample.add(("rs", Some(Purpose::Offline)), &line, &[]);
    }
    // There is one guard file at most.
    let calls = format!("{take}(&file); {bring}(&file)");
    sample.add(("rs", Some(Purpose::Guard)), &calls, &[]);
    for name in [take, bring] {
        sample.add(("rs", None), &format!("{name}(&file)"), &[name]);
        // Of a disk that the guard authorised.
        for line in [
            format!("disk.{name}().unwrap();"),
            format!("fn {name}(&self) -> io::Result<()>;"),
            format!("pub fn {name}(&mut self) {{"),
        ] {
            sample.add(("rs", None), &line, &[]);
        }
    }
}

fn add_deletion(sample: &mut Sample) {
    let others = [
        Purpose::Read,
        Purpose::Offline,
        Purpose::Harness,
        Purpose::Script,
        Purpose::Mention,
        Purpose::RefusalTest,
    ];
    for name in DELETION {
        for line in [format!("x.{name}(id);"), format!("// \"{name}\"")] {
            sample.add(("cpp", None), &line, &[name]);
            sample.add_for(&others, &line, &[name]);
            sample.add(("rs", Some(Purpose::Deletion)), &line, &[]);
        }
    }
    // Such a file may do nothing else that is looked for.
    for (line, what) in [
        (format!("{}(x)", APIS[0]), APIS[0]),
        (format!("{}X", CONTROL_CODES[0]), CONTROL_CODES[0]),
        (format!("\"{}0\"", DEVICE_PATHS[4].0), DEVICE_PATHS[4].1),
        (format!("{}(x)", OFFLINE[0]), OFFLINE[0]),
        (format!("{}(x)", OFFLINE[1]), OFFLINE[1]),
        (format!("run(\"{}\")", PROGRAMS[3]), PROGRAMS[3]),
    ] {
        sample.add(("rs", Some(Purpose::Deletion)), &line, &[what]);
    }
}

/// The purposes of a file that names programs without a report.
const HARNESS: [Purpose; 2] = [Purpose::Harness, Purpose::Script];

fn add_programs(sample: &mut Sample) {
    for program in PROGRAMS {
        let command = [
            format!("run(\"{program}\")"),
            format!("run(\"{program} /x\")"),
            format!("run(r\"C:\\Windows\\{program}.exe\")"),
            format!("join(\"{}.EXE\")", program.to_uppercase()),
        ];
        // Not where a command starts, which is found only by the whole word.
        let inside = [
            format!("run(\"cmd /c {program} /x\")"),
            format!("run(\"sudo {program}\")"),
            format!("run(\"Start-Process {program} -Wait\")"),
            format!("Err(\"not closed: {program} is underway\")"),
            format!("let x = {program}.run();"),
        ];
        for line in &command {
            sample.add(("rs", Some(Purpose::Mention)), line, &[program]);
        }
        for line in command.iter().chain(&inside) {
            sample.add(("rs", None), line, &[program]);
            sample.add(("rs", Some(Purpose::Read)), line, &[program]);
            sample.add_for(&HARNESS, line, &[]);
        }
        for line in [
            format!("  run: {program} /x"),
            format!("  run: cmd /c {program} /x"),
            format!("        sudo {program}"),
        ] {
            sample.add(("yml", None), &line, &[program]);
        }
        sample.add(("cmd", None), &format!("cd x && {program} /x"), &[program]);
        sample.add(("ps1", None), &format!("{program} -x"), &[program]);
    }
}

fn add_other_commands(sample: &mut Sample) {
    for format in FORMAT_COMMANDS {
        let line = format!("system.{format};");
        sample.add(("rs", None), &line, &[format]);
        sample.add(("rs", Some(Purpose::Mention)), &line, &[format]);
        sample.add(("rs", Some(Purpose::Harness)), &line, &[]);
    }
    for cmdlet in CMDLETS {
        // Any verb, and any case.
        let verb = if cmdlet.starts_with('-') {
            "Remove"
        } else {
            ""
        };
        let command = format!("{verb}{cmdlet}");
        for line in [
            format!("\"$disk | {command} -Confirm:$false\""),
            format!("  run: {}", command.to_lowercase()),
            format!("{command}AccessPath"),
        ] {
            sample.add(("rs", None), &line, &[cmdlet]);
            sample.add(("yml", Some(Purpose::Mention)), &line, &[cmdlet]);
            sample.add(("rs", Some(Purpose::Read)), &line, &[cmdlet]);
            sample.add_for(&HARNESS, &line, &[]);
        }
    }
    // The text of a script is started in another file.
    let start = format!("{START}(program)");
    sample.add(("rs", Some(Purpose::Script)), &start, &[START]);
    sample.add(("rs", Some(Purpose::Harness)), &start, &[]);
}

/// Mentions that are not a use.
fn add_mentions(sample: &mut Sample) {
    let [check, part] = [PROGRAMS[5], PROGRAMS[0]];
    for line in [
        format!("//! one that {check} has changed"),
        format!("    // \"{check} /f\""),
        format!("/// {}", CMDLETS[0]),
        format!("my_{part}(); {part}s(); {part}2"),
        format!("x {} y {}", CMDLETS[4], CMDLETS[5]),
    ] {
        sample.add(("rs", None), &line, &[]);
    }
    for line in [
        format!("Err(\"not closed: {check} is marked as underway\")"),
        format!("(\"{check}, both\", \"{check} underway\")"),
        format!("\"{check} is marked\""),
        format!("        shell: {}", PROGRAMS[8]),
    ] {
        sample.add(("rs", Some(Purpose::Mention)), &line, &[]);
    }
    let api = format!("{}(x)", APIS[0]);
    sample.add(("rs", Some(Purpose::Mention)), &api, &[APIS[0]]);
    sample.add(("md", None), &format!("{api} `{part} /s`"), &[]);
    sample.add(("rs", None), &format!("{}MappingW(x)", APIS[0]), &[]);
    sample.add(("rs", Some(Purpose::Read)), &format!("{}(x)", APIS[4]), &[]);
}

/// Write-guard AC-14.
#[test]
fn source_search_finds_violations() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert_eq!(search(&repository, ALLOWED), []);

    let mut sample = Sample::default();
    add_names_and_paths(&mut sample);
    add_write_requests(&mut sample);
    add_offline(&mut sample);
    add_deletion(&mut sample);
    add_programs(&mut sample);
    add_other_commands(&mut sample);
    add_mentions(&mut sample);
    sample.assert_reported();
}

#[test]
fn second_guard_file_and_missing_listed_file_are_reported() {
    let files = ["a.rs", "b.rs"].map(|name| (name.to_owned(), String::new()));
    let allowed = [
        ("a.rs", Purpose::Guard),
        ("b.rs", Purpose::Guard),
        ("gone.rs", Purpose::Read),
    ];

    let found = search_sample(&files, &allowed);

    let expected = [
        Finding::new("b.rs", 1, SECOND_GUARD),
        Finding::new("gone.rs", 1, MISSING),
    ];
    assert_eq!(found, expected);
}

/// The samples above only show that the search finds the names that it knows.
#[test]
fn names_of_the_offline_functions_are_those_of_the_code() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../skugga-os/src/windows/offline.rs");
    let code = fs::read_to_string(file).unwrap();
    let [take, bring, set] = OFFLINE;
    for text in [
        format!("fn {take}("),
        format!("fn {bring}("),
        set.to_owned(),
    ] {
        assert!(code.contains(&text), "{text}");
    }
}
