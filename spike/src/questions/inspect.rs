//! Q1, Q2 and Q4 for one disk.

use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::Storage::Vhd::{
    GET_STORAGE_DEPENDENCY_FLAG_DISK_HANDLE, GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES,
};

use crate::os::disk::Query;
use crate::os::virtual_disk::{Dependency, dependencies, file_identity};
use crate::os::{Access, open};
use crate::report::{Facts, done, outcome};

const QUERIES: [(&str, Query); 11] = [
    ("Q1", Query::DeviceDescriptor),
    ("Q1", Query::DeviceId),
    ("Q1", Query::DeviceNumber),
    ("Q1", Query::Geometry),
    ("Q1", Query::PartitionInfo),
    ("Q1", Query::Length),
    ("Q1", Query::Capacity),
    ("Q1", Query::AccessAlignment),
    ("Q1", Query::Layout),
    ("Q4", Query::Attributes),
    ("Q4", Query::IsWritable),
];

/// More than a runner has. A number above it is asked for by the machine step.
const NUMBERS: std::ops::Range<u32> = 0..32;

#[derive(Debug, Clone, Copy)]
pub struct Disk<'a> {
    pub number: u32,
    pub name: &'a str,
    /// Belongs to an image of the probe. Only then is a query that failed for another reason
    /// than missing access repeated with more access.
    pub is_own: bool,
}

pub fn path_of(number: u32) -> PathBuf {
    PathBuf::from(format!(r"\\.\PhysicalDrive{number}"))
}

/// The numbers of all disks. Opens them with no access.
pub fn existing() -> Vec<u32> {
    let mut numbers = Vec::new();
    for number in NUMBERS {
        match open(&path_of(number), Access::None) {
            Ok(_) => numbers.push(number),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            result => println!(
                "Q1 | disk {number} | open | access None | {}",
                done(&result)
            ),
        }
    }
    println!("Q1 | all | disks that exist | access None | {numbers:?}");
    numbers
}

/// Prints all facts about a disk, and returns the paths of its backing files.
pub fn inspect(disk: Disk) -> Vec<PathBuf> {
    let started = Instant::now();
    let mut facts = Facts::default();
    for (question, query) in QUERIES {
        let answer = disk.ask(question, &format!("{query:?}"), |file| query.ask(file));
        facts.append(answer.unwrap_or_default());
    }
    let of = |name| facts.values(name);
    println!(
        "ANSWER Q1 | {disk} | bus_type={} serial={} size={} sector={} guid={} number={}",
        of("bus_type"),
        of("serial"),
        of("size"),
        of("sector"),
        of("guid"),
        of("number")
    );
    println!(
        "ANSWER Q4 | {disk} | offline={} read_only={} is_writable={}",
        of("offline"),
        of("read_only"),
        of("is_writable")
    );
    let backing = disk.backing_files();
    println!(
        "Q1 | {disk} | time for all queries | - | {} ms",
        started.elapsed().as_millis()
    );
    backing
}

impl fmt::Display for Disk<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "disk {} ({})", self.number, self.name)
    }
}

impl Disk<'_> {
    /// Asks with no access first, and only if that is not enough with the right to read. Prints
    /// each attempt.
    fn ask<T: fmt::Display>(
        self,
        question: &str,
        query: &str,
        ask: impl Fn(&File) -> io::Result<T>,
    ) -> Option<T> {
        let attempt = |access| {
            let result = open(&path_of(self.number), access).and_then(|file| ask(&file));
            println!(
                "{question} | {self} | {query} | access {access:?} | {}",
                outcome(&result)
            );
            result
        };
        match attempt(Access::None) {
            Ok(answer) => Some(answer),
            Err(error) if self.is_own || is_denied(&error) => attempt(Access::ReadData).ok(),
            Err(_) => None,
        }
    }

    fn backing_files(self) -> Vec<PathBuf> {
        let disk = GET_STORAGE_DEPENDENCY_FLAG_DISK_HANDLE;
        let hosts = disk | GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES;
        let mut files = Vec::new();
        for (name, flags) in [("dependency DISK", disk), ("dependency DISK+HOST", hosts)] {
            let found = self.ask("Q2", name, |file| dependencies(file, flags).map(Entries));
            let Entries(entries) = found.unwrap_or_default();
            println!("ANSWER Q2 | {self} | {name} | {} entries", entries.len());
            let lines = entries
                .iter()
                .map(|it| format!("Q2 | {self} | {name} entry | - | {it}"));
            lines.for_each(|line| println!("{line}"));
            files.extend(entries.iter().filter_map(Dependency::backing_file));
        }
        files.sort();
        files.dedup();
        for file in &files {
            print_identity("Q2", file);
        }
        files
    }
}

#[derive(Default)]
struct Entries(Vec<Dependency>);

impl fmt::Display for Entries {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "entries={}", self.0.len())
    }
}

fn is_denied(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_ACCESS_DENIED.cast_signed())
}

pub fn print_identity(question: &str, file: &Path) -> Option<String> {
    let identity = file_identity(file);
    let name = file.display();
    println!(
        "{question} | {name} | file identity | access None | {}",
        outcome(&identity)
    );
    identity.ok()
}
