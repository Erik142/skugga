//! Q4 and Q5: what the handle of a lock file does after the server closed the file.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::holder::{Holder, LOCK, LOCK_SHARED, open_lock_file, try_lock};
use crate::place::{self, SHARES};
use crate::programs::{net, powershell};
use crate::report::{Facts, error_code, outcome, say};
use crate::win::{self, query};

/// Closes the open file whose name is given, or its whole session.
type Close = fn(&str) -> Result<(), String>;
const CLOSERS: [(&str, Close); 3] = [
    ("net_file", close_with_net_file),
    ("net_session", close_sessions),
    ("powershell", close_with_powershell),
];

/// The table that `net file` prints shortens long paths, so each entry is asked for by itself.
fn close_with_net_file(name: &str) -> Result<(), String> {
    let table = net(&["file"])?;
    let first_words = table
        .lines()
        .filter_map(|line| line.split_whitespace().next());
    let ids = first_words.filter(|word| word.bytes().all(|byte| byte.is_ascii_digit()));
    let mut closed = false;
    for id in ids {
        // It may have been closed since the table was printed.
        if net(&["file", id]).is_ok_and(|entry| entry.contains(name)) {
            net(&["file", id, "/close"])?;
            closed = true;
        }
    }
    if closed {
        return Ok(());
    }
    Err(format!(
        "{name} is not listed: {}",
        table.replace('\n', " / ")
    ))
}

fn close_sessions(_: &str) -> Result<(), String> {
    net(&["session", "/delete", "/y"]).map(drop)
}

fn close_with_powershell(name: &str) -> Result<(), String> {
    let script = format!(
        "$open = @(Get-SmbOpenFile | Where-Object {{ $_.Path -like '*{name}' }}); \
         if ($open.Count -eq 0) {{ throw 'not listed' }}; \
         $open | Close-SmbOpenFile -Force"
    );
    powershell(&script).map(drop)
}

/// What `LockHandle::confirm` does: a write through the held handle, and a flush. The error says
/// which of them failed.
fn confirm(mut file: &File) -> Result<(), String> {
    let written = file.seek(SeekFrom::Start(0));
    say("write", written.and_then(|_| file.write_all(&[0])))?;
    say("flush", file.sync_all())
}

struct Closed {
    /// The old handle can still write.
    survived: bool,
    /// What another process got that asked for the lock.
    other: String,
}

/// Q4. PASS: with one of the ways, the lock is free for others and the old handle is of no use.
/// DOUBLE: an old handle can write while another process has the lock. SURVIVES: a file was
/// closed, but its handle goes on (BR-03 in doubt). LOCK_STAYS: the handle is of no use, but
/// nobody else gets the lock. CANNOT_CLOSE: no way works.
pub fn write_on_a_closed_handle(directory: &Path, facts: &mut Facts) -> Result<String, String> {
    let share = place::share(SHARES[0], directory)?;
    let mut verdicts = Vec::new();
    for closer in CLOSERS {
        let verdict = judge(&share, closer, facts);
        facts.note(closer.0, verdict);
        verdicts.push((verdict, closer.0));
    }
    // DOUBLE counts most: it is a danger even if another way works.
    for verdict in ["DOUBLE", "PASS", "SURVIVES", "LOCK_STAYS"] {
        let ways = verdicts.iter().filter(|(it, _)| *it == verdict);
        let ways: Vec<_> = ways.map(|(_, name)| *name).collect();
        if !ways.is_empty() {
            return Ok(format!("{verdict}({})", ways.join(",")));
        }
    }
    Ok("CANNOT_CLOSE".to_owned())
}

fn judge(share: &Path, (closer, close): (&str, Close), facts: &mut Facts) -> &'static str {
    // Once on its own, and once after another process tried to take the lock.
    let mut results = Vec::new();
    for contested in [false, true] {
        let suffix = if contested { "contested" } else { "alone" };
        let name = format!("{closer}_{suffix}");
        let result = close_writer(&share.join(&name), close, contested, facts);
        if let Err(error) = &result {
            facts.note(&name, format!("[{error}]"));
        }
        results.push(result);
    }
    match &results[..] {
        [Ok(alone), Ok(contested)] => match contested.other.starts_with("taken") {
            true if contested.survived => "DOUBLE",
            _ if alone.survived || contested.survived => "SURVIVES",
            true => "PASS",
            false => "LOCK_STAYS",
        },
        _ => "CANNOT_CLOSE",
    }
}

fn close_writer(
    path: &Path,
    close: Close,
    contested: bool,
    facts: &mut Facts,
) -> Result<Closed, String> {
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let (file, answer) = try_lock(path, LOCK);
    let file = file.ok_or(answer)?;
    confirm(&file)?;
    close(name)?;
    let holder = contested.then(|| wait_for_lock(path)).transpose()?;
    let first = confirm(&file);
    // A lost lock must stay lost.
    let again = confirm(&file);
    let other = holder.map_or("not_asked".to_owned(), |(_, answer)| answer);
    let text = format!(
        "other:{other},first:{},again:{}",
        outcome(&first),
        outcome(&again)
    );
    facts.note(name, text);
    Ok(Closed {
        survived: first.is_ok() || again.is_ok(),
        other,
    })
}

/// Another process asks for the lock for up to 5 s (FR-08), and keeps it if it gets it.
fn wait_for_lock(path: &Path) -> Result<(Holder, String), String> {
    let started = Instant::now();
    loop {
        let (holder, answer) = Holder::start(LOCK, path)?;
        let elapsed = started.elapsed();
        if answer == "taken" || elapsed > Duration::from_secs(5) {
            return Ok((holder, format!("{answer}@{}ms", elapsed.as_millis())));
        }
        drop(holder);
        thread::sleep(Duration::from_millis(100));
    }
}

type Query = fn(&File) -> io::Result<()>;
/// Requests that write nothing. The last one needs a handle with write access.
const QUERIES: [(&str, Query); 8] = [
    ("metadata", |file| file.metadata().map(drop)),
    ("seek_end", |mut file| file.seek(SeekFrom::End(0)).map(drop)),
    ("read", |file| file.seek_read(&mut [0], 0).map(drop)),
    ("basic_info", |file| {
        query(file, win::FILE_BASIC_INFO).map(drop)
    }),
    ("standard_info", |file| {
        query(file, win::FILE_STANDARD_INFO).map(drop)
    }),
    ("stream_info", |file| {
        query(file, win::FILE_STREAM_INFO).map(drop)
    }),
    ("id_info", |file| query(file, win::FILE_ID_INFO).map(drop)),
    ("sync_all", File::sync_all),
];

/// Q5. PASS: names the queries that fail on a closed handle of `locks/readers`, both of a reader
/// and of forget or prune. FAIL: there is none, and the check of FR-22 and FR-23 is blocked.
/// Only a file closed by itself counts: after the end of a session, a handle may come back.
pub fn query_on_a_closed_handle(directory: &Path, facts: &mut Facts) -> Result<String, String> {
    let share = place::share(SHARES[0], directory)?;
    let mut decided = None;
    for (closer, close) in CLOSERS {
        // PowerShell closes files as `net file` does, so it is only the replacement.
        if closer == "powershell" && decided.is_some() {
            continue;
        }
        let failing = failing_queries(&share, closer, close, facts);
        if closer != "net_session" {
            decided = decided.or(failing.ok());
        }
    }
    match decided {
        None => Err("no way to close a file".to_owned()),
        Some(names) if names.is_empty() => Ok("FAIL".to_owned()),
        Some(names) => Ok(format!("PASS({})", names.join(","))),
    }
}

fn failing_queries(
    share: &Path,
    closer: &str,
    close: Close,
    facts: &mut Facts,
) -> Result<Vec<&'static str>, String> {
    let mut failing = Vec::new();
    for (query, ask) in QUERIES {
        let mut fails = true;
        for kind in [LOCK_SHARED, LOCK] {
            // With an end, so that no name is a part of another one.
            let label = format!("{closer}_{query}_{kind}.lck");
            let answer = ask_after_close(&share.join(&label), &label, kind, (close, ask));
            let answer = answer.inspect_err(|error| facts.note(&label, format!("[{error}]")))?;
            facts.note(&label, &answer);
            fails &= answer.starts_with("fails:");
        }
        if fails {
            failing.push(query);
        }
    }
    Ok(failing)
}

/// Asks right before the close, so that the client may have the answer in its cache, and right
/// after it. Each query has a file of its own, because an error may change what comes next.
fn ask_after_close(
    path: &Path,
    name: &str,
    kind: &str,
    (close, ask): (Close, Query),
) -> Result<String, String> {
    say("lock file", open_lock_file(path, true))?;
    let (file, answer) = try_lock(path, kind);
    let file = file.ok_or(answer)?;
    if let Err(error) = ask(&file) {
        return Ok(format!("unusable:{}", error_code(&error)));
    }
    close(name)?;
    Ok(match ask(&file) {
        Ok(()) => "ANSWERS".to_owned(),
        Err(error) => format!("fails:{}", error_code(&error)),
    })
}
