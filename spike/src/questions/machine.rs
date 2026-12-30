//! Q1, Q2 and Q4 for the disks of the machine, and Q3.

use std::collections::BTreeSet;
use std::io;

use super::inspect::{Disk, existing, inspect, path_of};
use crate::os::volume::{
    disks_of, firmware, page_files, registry_number, registry_text, system_partition_of_the_kernel,
    windows_directory,
};
use crate::os::{Access, open};
use crate::programs::{Query, Request};
use crate::report::{done, error_text, outcome, print_output};
use crate::runner::Runner;

type Numbers = BTreeSet<u32>;

pub fn ask(runner: &Runner) -> Result<(), String> {
    print_output("INFO | Get-Disk", &runner.powershell(Query::Disks));
    print_output(
        "INFO | Get-Partition",
        &runner.powershell(Query::Partitions),
    );
    let disks = existing();
    for number in &disks {
        inspect(Disk {
            number: *number,
            name: "machine",
            is_own: false,
        });
    }
    let missing = open(&path_of(9999), Access::None);
    println!("Q1 | disk 9999 | open | access None | {}", done(&missing));
    places(runner);
    san_policy(runner);
    if disks.is_empty() {
        return Err("no disk could be opened".to_owned());
    }
    Ok(())
}

fn places(runner: &Runner) {
    println!(
        "Q3 | firmware | GetFirmwareType, 1 BIOS, 2 UEFI | - | {}",
        outcome(&firmware())
    );

    let windows = one("Windows folder", windows_directory());
    compare(runner, "Windows", &windows, Query::WindowsDisk);

    let registry = one(
        "system partition (registry)",
        registry_text(r"SYSTEM\Setup", "SystemPartition"),
    );
    let kernel = one(
        "system partition (kernel)",
        system_partition_of_the_kernel(),
    );
    compare(
        runner,
        "system partition by registry",
        &registry,
        Query::SystemPartitionDisks,
    );
    compare(
        runner,
        "system partition by kernel",
        &kernel,
        Query::SystemPartitionDisks,
    );
    // Compared by eye with the partition types that the Layout queries of Q1 print.
    let efi = runner.powershell(Query::EfiPartitionDisks);
    print_output("Q3 | EFI partition | PowerShell, disks", &efi);

    let files = page_files();
    println!("Q3 | page files | K32EnumPageFilesW | - | {}", done(&files));
    print_output(
        "Q3 | page files | PowerShell, names",
        &runner.powershell(Query::PageFiles),
    );
    // One page file that cannot be placed makes the whole answer unknown.
    let disks: Option<Vec<Numbers>> = files.ok().and_then(|files| {
        let disks = files.into_iter().map(|file| one("page file", Ok(file)));
        disks.collect()
    });
    let disks = disks.map(|disks| disks.into_iter().flatten().collect());
    compare(runner, "page files", &disks, Query::PageFileDisks);
}

/// The disks of a file, a folder or a volume whose name was asked for. `None` if unknown.
fn one(what: &str, name: io::Result<String>) -> Option<Numbers> {
    println!("Q3 | {what} | name | - | {}", outcome(&name));
    let name = name.ok()?;
    let disks = disks_of(&name).map(|disks| disks.into_iter().collect::<Numbers>());
    let text = disks.as_ref().map(|disks| format!("{disks:?}"));
    match &text {
        Ok(text) => println!("Q3 | {name} | disk extents | access None | ok {text}"),
        Err(error) => println!(
            "Q3 | {name} | disk extents | access None | {}",
            error_text(error)
        ),
    }
    disks.ok()
}

fn compare(runner: &Runner, what: &str, found: &Option<Numbers>, query: Query) {
    let output = runner.powershell(query);
    let expected = output.as_ref().map_err(String::clone).and_then(|output| {
        let numbers = output.lines().map(str::parse::<u32>);
        numbers
            .collect::<Result<Numbers, _>>()
            .map_err(|error| format!("{error} in {output:?}"))
    });
    let is_equal = matches!((found, &expected), (Some(one), Ok(other)) if one == other);
    println!("ANSWER Q3 | {what} | equal={is_equal} found={found:?} PowerShell={expected:?}");
}

fn san_policy(runner: &Runner) {
    print_output(
        "ANSWER Q4 | san | diskpart",
        &runner.diskpart(Request::ShowSanPolicy),
    );
    let policy = registry_number(
        r"SYSTEM\CurrentControlSet\Services\partmgr\Parameters",
        "SanPolicy",
    );
    println!(
        "ANSWER Q4 | san | registry partmgr SanPolicy | {}",
        outcome(&policy)
    );
    print_output(
        "ANSWER Q4 | san | NewDiskPolicy",
        &runner.powershell(Query::NewDiskPolicy),
    );
}
