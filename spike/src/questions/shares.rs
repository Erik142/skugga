//! Q3: shares and the locks on them.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::holder::{Holder, LOCK, LOCK_SHARED, open_lock_file, try_lock};
use crate::place::{self, SHARES};
use crate::report::{Facts, code, outcome, say};

/// PASS: both shares can be used, all conflicting locks are refused, others are not, and a
/// killed process leaves no lock.
pub fn locks_exclude(directory: &Path, facts: &mut Facts) -> Result<String, String> {
    let first = place::share(SHARES[0], directory)?;
    facts.note("share", "ok");
    let second = place::share(SHARES[1], directory);
    facts.note("second_share", outcome(&second));
    let mut good = second.is_ok();
    say("lock file", open_lock_file(&directory.join("lock"), true))?;

    let own = first.join("lock");
    let mut places: Vec<(&str, PathBuf)> = vec![
        ("same_share", own.clone()),
        ("local", directory.join("lock")),
    ];
    places.extend(
        second
            .ok()
            .map(|share| ("second_share", share.join("lock"))),
    );
    // Another server name, so another session, as of a second client. Not needed for a PASS.
    let other_session = PathBuf::from(format!(r"\\127.0.0.1\{}\lock", SHARES[0]));
    let reached = fs::metadata(&other_session);
    facts.note("other_session", code(&reached));
    places.extend(reached.is_ok().then_some(("other_session", other_session)));
    for (name, other) in &places {
        good &= exclude_each_other((name, &own, other), facts);
        good &= exclude_each_other((&format!("{name}_reversed"), other, &own), facts);
    }
    good &= free_after_kill(&own, facts)?;

    let removed = SHARES.map(place::unshare);
    facts.note("remove", outcome(&removed[0]));
    good &= removed[0].is_ok();
    facts.note("path_after_removal", code(&fs::metadata(&first)));
    Ok(if good { "PASS" } else { "FAIL" }.to_owned())
}

/// Tries each pair of locks. Returns whether the conflicting ones are refused and others not.
fn exclude_each_other((name, from, to): (&str, &Path, &Path), facts: &mut Facts) -> bool {
    let mut good = true;
    for (held, asked, expected) in [
        (LOCK, LOCK, "blocked"),
        (LOCK, LOCK_SHARED, "blocked"),
        (LOCK_SHARED, LOCK, "blocked"),
        (LOCK_SHARED, LOCK_SHARED, "taken"),
    ] {
        let text = attempt(from, held, to, asked).unwrap_or_else(|error| format!("[{error}]"));
        good &= text.starts_with(expected);
        facts.note(&format!("{name}:{held}/{asked}"), text);
    }
    good
}

/// Another process holds a lock through one path, and this one asks for it through another.
fn attempt(from: &Path, held: &str, to: &Path, asked: &str) -> Result<String, String> {
    let _holder = Holder::expect(held, from, "taken")?;
    let started = Instant::now();
    let (_file, text) = try_lock(to, asked);
    Ok(format!("{text}@{}ms", started.elapsed().as_millis()))
}

fn free_after_kill(path: &Path, facts: &mut Facts) -> Result<bool, String> {
    let holder = Holder::expect(LOCK, path, "taken")?;
    let started = Instant::now();
    holder.kill();
    let mut text = try_lock(path, LOCK).1;
    while text != "taken" && started.elapsed().as_secs() < 30 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        text = try_lock(path, LOCK).1;
    }
    let elapsed = started.elapsed();
    facts.note("after_kill", format!("{text}@{}ms", elapsed.as_millis()));
    Ok(text == "taken" && elapsed.as_secs() < 5)
}
