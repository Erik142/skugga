//! Where the guard finds what Windows runs from, on the real Windows of a runner. No test here asks
//! for write access to a disk, and each needs the harness, which refuses every other computer.
#![cfg(windows)]

#[path = "../../skugga-repo/tests/common/ledger.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod ledger;
#[path = "../../skugga-repo/tests/common/vhdx.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod vhdx;

use std::collections::BTreeSet;

use skugga_guard::{Answer, check, system_places};
use vhdx::Harness;
use vhdx::queries::Query;

/// What PowerShell reports, line by line.
fn ask(query: Query) -> Vec<String> {
    let folder = tempfile::tempdir().unwrap();
    let variable = |name: &str| std::env::var(name).ok();
    let output = query.run(&folder.path().join("output.log"), variable);
    let output = output.unwrap();
    println!("{query:?}: {output:?}");
    let lines = output.lines().map(str::trim);
    lines
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The numbers after `prefix`.
fn numbers(lines: &[String], prefix: &str) -> BTreeSet<u32> {
    let numbers = lines.iter().filter_map(|line| line.strip_prefix(prefix));
    numbers.map(|number| number.parse().unwrap()).collect()
}

fn known(place: Answer<Vec<u32>>) -> BTreeSet<u32> {
    place.unwrap().into_iter().collect()
}

/// Write-guard AC-17.
#[test]
fn system_places_equal_those_of_windows() {
    // While it exists, no other test attaches a disk.
    let _harness = Harness::start().unwrap();
    let places = system_places();
    println!("{places:?}");

    let system = ask(Query::SystemDisks);
    let windows = numbers(&system, "windows ");
    let boot = numbers(&system, "boot ");
    assert!(!windows.is_empty() && !boot.is_empty());
    assert_eq!(known(places.windows), windows);
    assert_eq!(known(places.boot), boot);
    let page_files = numbers(&ask(Query::PageFileDisks), "");
    let found = known(places.page_files);
    println!("page files: guard {found:?}, Windows {page_files:?}");
    // The runner has one. Two empty answers would show nothing.
    assert!(!page_files.is_empty(), "Windows reports no page file");
    assert!(!found.is_empty(), "the guard finds no page file");
    assert_eq!(found, page_files);
}

#[test]
fn accepts_a_ledger_vhdx_without_a_repository() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("blank").unwrap();
    vhdx.attach().unwrap();
    check(vhdx.disk_number().unwrap()).unwrap();
}
