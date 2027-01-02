//! Restores to a disk in other processes: some are killed, and one has the disk that another one
//! wants. Every disk here is an image of the harness, which refuses every computer other than a
//! hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "../../skugga-engine/tests/support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "../../skugga-engine/tests/support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "../../skugga-engine/tests/support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "../../skugga-engine/tests/support/ntfs_volume.rs"]
mod ntfs_volume;
#[path = "../../skugga-engine/tests/support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "restore_disk_processes/child.rs"]
mod restoring_child;
#[path = "common/synthetic.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod synthetic;
#[path = "restore_disk_processes/target.rs"]
mod target;

use std::hash::{BuildHasher, RandomState};
use std::thread;
use std::time::{Duration, Instant};

use common::child::run_as_child;
use common::folder::Folder;
use common::restoring::Asked;
use common::run::new_repository;
use common::vhdx::Harness;
use restored_image::assert_same_image;
use restoring_child::{RESTORED, read_line, restore_as_child};
use skugga_engine::Error;
use target::{State, Target, content, tell};

const KILLS: usize = 20;
/// What the child that lets another restore start writes, and then waits.
const CHECKS: &str = "in phase 1";
const CONTENT: &str = "in phase 3";
/// The disk is offline, its ends are erased and flushed, and some content is written.
const CONTENT_STEP: usize = 7;
/// A child that is to be killed waits this long before each step, so that a kill can hit it there.
const PAUSE: Duration = Duration::from_millis(5);
/// A bit more than writing a chunk takes together with the pause.
const MAX_DELAY_US: u64 = 20_000;

/// The state after this many steps of a restore that has `all` steps. The first one takes the disk
/// offline, and the last but one writes the primary table.
const fn state_after(steps: usize, all: usize) -> State {
    match steps {
        0 | 1 => State::Unchanged,
        _ if steps < all - 1 => State::Incomplete,
        _ => State::Complete,
    }
}

/// When a child is killed.
struct Moment {
    /// The child has said that it is about to do this step, or has restored everything.
    step: usize,
    /// How much later it is killed.
    delay: Duration,
}

impl Moment {
    /// A random one of a restore with `all` steps. Most steps write content, so a quarter of the
    /// kills each is for what comes before the first write and for the tables.
    fn random(kill: usize, all: usize, random: &RandomState) -> Self {
        // The tables have four steps. After them, the restore has ended.
        let steps = match kill % 4 {
            0 => 0..3,
            1 => all - 3..all + 2,
            _ => 3..all - 3,
        };
        let step = random.hash_one(("step", kill)) as usize % steps.len();
        let delay = random.hash_one(("delay", kill)) % MAX_DELAY_US;
        Self {
            step: steps.start + step,
            delay: Duration::from_micros(delay),
        }
    }
}

const KILLED: &str = "killed_disk_restore_can_be_repeated";

/// The first kill, of a child that has restored everything. Returns how many steps that took.
fn count_steps(target: &Target) -> usize {
    target.reset();
    let child = target.start(KILLED);
    let mut steps = 0;
    loop {
        let line = child.line();
        if line == RESTORED {
            break;
        }
        assert_eq!(line, steps.to_string());
        steps += 1;
    }
    assert_eq!(child.kill(), [""; 0]);
    assert!(!target.is_online_after_release("restored"));
    assert_eq!(target.state(&target.old, "restored"), State::Complete);
    // Without the checks.
    steps - 1
}

/// Kills a restore that has `all` steps, and repeats it. Returns what the kill left.
fn kill_and_repeat(target: &Target, moment: &Moment, all: usize, case: &str) -> State {
    let before = target.reset();
    let child = target.start(KILLED);
    for step in 0..=moment.step {
        let expected = match step > all {
            true => RESTORED.to_owned(),
            false => step.to_string(),
        };
        assert_eq!(child.line(), expected, "{case}");
    }
    thread::sleep(moment.delay);
    // The child has announced one more step with each of these lines.
    let latest = moment.step + child.kill().len();

    let online = target.is_online_after_release(case);
    let state = target.state(&before, case);

    println!("{case}, in step {latest}: {state:?}, online: {online}");
    // The latest step was done or not. Step 0 changes nothing, and step 1 takes the disk offline.
    let allowed = [latest.saturating_sub(1), latest].map(|steps| state_after(steps, all));
    assert!(allowed.contains(&state), "{case}: {state:?}");
    let is_allowed = if online { latest <= 1 } else { latest >= 1 };
    assert!(is_allowed, "{case}: online: {online}");

    target
        .restore()
        .unwrap_or_else(|error| panic!("{case}: {error:?}"));
    assert_same_image(&content(target.number), &target.restored, case);
    assert!(!target.is_online_after_release(case), "{case}");
    state
}

/// Disk-restore AC-11.
#[test]
fn killed_disk_restore_can_be_repeated() {
    run_as_child(|root| {
        restore_as_child(root, |step| {
            eprintln!("{step}");
            thread::sleep(PAUSE);
        });
    });
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("killed").unwrap();
    vhdx.attach().unwrap();
    let folder = Folder::new("killed");
    let repository = new_repository(folder.path());
    let target = Target::new(&vhdx, &repository);
    let started = Instant::now();
    let all = count_steps(&target);
    println!("{all} steps, {:?}", started.elapsed());

    let random = RandomState::new();
    let mut states = vec![State::Complete];
    for kill in 1..=KILLS {
        let moment = Moment::random(kill, all, &random);
        let Moment { step, delay } = moment;
        let case = format!("kill {kill}, {delay:?} after step {step} of {all}");
        states.push(kill_and_repeat(&target, &moment, all, &case));
    }

    for state in [State::Unchanged, State::Incomplete, State::Complete] {
        let count = states.iter().filter(|it| **it == state).count();
        println!("{state:?} after {count} of {} kills", states.len());
    }
    println!("{:?}", started.elapsed());
    assert!(states.contains(&State::Incomplete));
}

/// Tries to restore to a disk that a child restores to.
fn expect_refused(target: &Target, case: &str) {
    let started = Instant::now();
    let result = target.restore();
    let time = started.elapsed();

    println!("{case}: refused after {time:?}");
    let Err(Error::InvalidArgument { detail }) = result else {
        panic!("{case}: {result:?}");
    };
    let expected = format!("another restore uses disk {}", target.number);
    assert_eq!(detail, expected, "{case}");
    assert!(time < Duration::from_secs(1), "{case}: {time:?}");
}

/// Disk-restore AC-22.
#[test]
fn disk_in_use_by_another_restore_is_refused() {
    run_as_child(|root| {
        restore_as_child(root, |step| {
            let phase = match step {
                0 => CHECKS,
                CONTENT_STEP => CONTENT,
                _ => return,
            };
            eprintln!("{phase}");
            read_line();
        });
    });
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("in-use").unwrap();
    vhdx.attach().unwrap();
    let folder = Folder::new("in-use");
    let repository = new_repository(folder.path());
    let target = Target::new(&vhdx, &repository);
    let asked = Asked {
        disk: target.number,
        folder: folder.path(),
    };
    let old = target.reset();

    let child = target.start("disk_in_use_by_another_restore_is_refused");
    for (phase, expected) in [(CHECKS, State::Unchanged), (CONTENT, State::Incomplete)] {
        assert_eq!(child.line(), phase);
        assert_eq!(target.state(&old, phase), expected);
        let before = content(target.number);
        expect_refused(&target, phase);
        assert_same_image(&content(target.number), &before, phase);
        assert_eq!(asked.is_offline(), phase == CONTENT, "{phase}");
        tell(&child, "go on");
    }
    assert_eq!(child.line(), RESTORED);
    child.finish();

    assert_same_image(&content(target.number), &target.restored, "restored");
    assert!(asked.is_offline());
}
