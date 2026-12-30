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
use rules::{APIS, DEVICE_PATHS, Finding, MISSING, PROGRAMS, SECOND_GUARD, WRITE_REQUESTS, search};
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
    for (raw, what) in DEVICE_PATHS {
        sample.add(("rs", None), &format!("open(r\"{raw}X\")"), &[what]);
        // As it stands in a string with escapes.
        let escaped = raw.replace('\\', "\\\\");
        sample.add(("rs", None), &format!("open(\"{escaped}X\")"), &[what]);
    }
}

fn add_write_requests(sample: &mut Sample) {
    for request in WRITE_REQUESTS {
        for purpose in [Purpose::Read, Purpose::RefusalTest] {
            sample.add(("rs", Some(purpose)), &format!("x.{request};"), &[request]);
        }
        // Only those two purposes promise not to write.
        sample.add(("rs", None), &format!("x.{request};"), &[]);
        sample.add(
            ("rs", Some(Purpose::Harness)),
            &format!("x.{request};"),
            &[],
        );
    }
}

fn add_programs(sample: &mut Sample) {
    for program in PROGRAMS {
        for line in [
            format!("run(\"{program}\")"),
            format!("run(\"{program} /x\")"),
            format!("run(r\"C:\\Windows\\{program}.exe\")"),
            format!("join(\"{}.EXE\")", program.to_uppercase()),
        ] {
            sample.add(("rs", None), &line, &[program]);
            sample.add(("rs", Some(Purpose::Read)), &line, &[program]);
            sample.add(("rs", Some(Purpose::Harness)), &line, &[]);
        }
        sample.add(("yml", None), &format!("  run: {program} /x"), &[program]);
        sample.add(("cmd", None), &format!("cd x && {program} /x"), &[program]);
        sample.add(("ps1", None), &format!("{program} -x"), &[program]);
    }
    let format = rules::FORMAT_COMMAND;
    sample.add(("rs", None), &format!("{format};"), &[format]);
    sample.add(("rs", Some(Purpose::Harness)), &format!("{format};"), &[]);
}

/// Mentions that are not a use.
fn add_mentions(sample: &mut Sample) {
    let [check, part] = [PROGRAMS[4], PROGRAMS[0]];
    for line in [
        format!("//! one that {check} has changed"),
        format!("// \"{check} /f\""),
        format!("Err(\"not closed: {check} is marked as underway\")"),
        format!("(\"{check}, both\", \"{check} underway\")"),
        format!("\"{check} is marked\""),
        format!("join(\"{part}.log\"); let {part} = {part}.run();"),
    ] {
        sample.add(("rs", None), &line, &[]);
    }
    sample.add(("md", None), &format!("{}(x) `{part} /s`", APIS[0]), &[]);
    sample.add(("rs", None), &format!("{}MappingW(x)", APIS[0]), &[]);
    sample.add(("rs", Some(Purpose::Read)), &format!("{}(x)", APIS[3]), &[]);
}

/// Write-guard AC-14.
#[test]
fn source_search_finds_violations() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert_eq!(search(&repository, ALLOWED), []);

    let mut sample = Sample::default();
    add_names_and_paths(&mut sample);
    add_write_requests(&mut sample);
    add_programs(&mut sample);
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
