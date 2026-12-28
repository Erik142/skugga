//! Q4 and Q5: what the handle of a lock file does after the server closed the file.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::holder::{Holder, LOCK, LOCK_SHARED, open_lock_file, try_lock};
use crate::place::{self, SHARES};
use crate::programs::{net, powershell};
use crate::report::{Facts, code, error_code, outcome, say};
use crate::win::{self, query};

/// Closes the open file whose name is given, or its whole session.
type Close = fn(&str) -> Result<(), String>;
const CLOSERS: [(&str, Close); 3] = [
    ("net_file", close_with_net_file),
    ("net_session", close_sessions),
    ("powershell", close_with_powershell),
];

/// The numbers under which the server has a file open for clients. The table that `net file`
/// prints shortens long paths, so each entry is asked for by itself.
fn open_ids(name: &str) -> Result<Vec<String>, String> {
    let table = net(&["file"])?;
    let first_words = table
        .lines()
        .filter_map(|line| line.split_whitespace().next());
    let ids = first_words.filter(|word| word.bytes().all(|byte| byte.is_ascii_digit()));
    // One may have been closed since the table was printed.
    let ids = ids.filter(|id| net(&["file", id]).is_ok_and(|entry| entry.contains(name)));
    Ok(ids.map(str::to_owned).collect())
}

fn close_with_net_file(name: &str) -> Result<(), String> {
    let ids = open_ids(name)?;
    if ids.is_empty() {
        return Err(format!("{name} is not listed"));
    }
    ids.iter()
        .try_for_each(|id| net(&["file", id, "/close"]).map(drop))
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

/// What is closed how: the lock of a writer, or that of a reader (AC-27 and AC-28).
const CASES: [(&str, Close, &str); 4] = [
    ("net_file", close_with_net_file, LOCK),
    ("net_file", close_with_net_file, LOCK_SHARED),
    ("net_session", close_sessions, LOCK),
    ("powershell", close_with_powershell, LOCK),
];

/// Q4. Each way to close is tried once per path that another process then asks through, with a
/// file of its own, because a contender that got the lock would block the next one.
///
/// PASS: names the ways and paths where the other process gets the lock while the old handle is
/// open, but of no use. DOUBLE: the old handle still works then. SURVIVES: it works, and nobody
/// else gets the lock. LOCK_STAYS: it does not work, and nobody else gets the lock.
pub fn write_on_a_closed_handle(directory: &Path, facts: &mut Facts) -> Result<String, String> {
    let own = place::share(SHARES[0], directory)?;
    let mut paths = vec![
        ("same_share", own.clone()),
        ("local", directory.to_owned()),
        ("second_share", place::share(SHARES[1], directory)?),
    ];
    let other_session = PathBuf::from(format!(r"\\127.0.0.1\{}", SHARES[0]));
    let reached = fs::read_dir(&other_session);
    facts.note("other_session", code(&reached));
    paths.extend(reached.is_ok().then_some(("other_session", other_session)));

    let mut verdicts = Vec::new();
    for (closer, close, held) in CASES {
        for (path, other) in &paths {
            let label = format!("{closer}/{held}/{path}");
            let name = format!("{closer}_{held}_{path}.lck");
            say("lock file", fs::write(directory.join(&name), ""))?;
            let result = contend(&own.join(&name), &other.join(&name), close, held);
            let (verdict, text) = result.unwrap_or_else(|error| ("CANNOT_CLOSE", error));
            facts.note(&label, format!("{verdict}[{text}]"));
            verdicts.push((verdict, label));
        }
    }
    // DOUBLE counts most: it is a danger even if another way works.
    for verdict in ["DOUBLE", "PASS", "SURVIVES", "LOCK_STAYS"] {
        let ways = verdicts.iter().filter(|(it, _)| *it == verdict);
        let ways: Vec<_> = ways.map(|(_, label)| label.as_str()).collect();
        if !ways.is_empty() {
            return Ok(format!("{verdict}({})", ways.join(",")));
        }
    }
    Ok("CANNOT_CLOSE".to_owned())
}

/// Closes the file of a lock that this process holds through `own`. Another process then asks
/// for it through `other`: at once, after the old handle was used, and after it was dropped.
fn contend(
    own: &Path,
    other: &Path,
    close: Close,
    held: &str,
) -> Result<(&'static str, String), String> {
    let name = own.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let (file, answer) = try_lock(own, held);
    let file = file.ok_or(answer)?;
    use_handle(&file, held)?;
    close(name)?;
    let listed = open_ids(name)?.len();

    let mut contender = Contender::new(other);
    let open = contender.ask(Duration::from_secs(60))?;
    // Twice, because a lost lock must stay lost.
    let uses = [use_handle(&file, held), use_handle(&file, held)];
    let used = contender.ask(Duration::from_secs(5))?;
    drop(file);
    let dropped = contender.ask(Duration::from_secs(10))?;

    let survived = uses.iter().any(Result::is_ok);
    let verdict = match (open.starts_with("taken"), survived) {
        (true, true) => "DOUBLE",
        (true, false) => "PASS",
        (false, true) => "SURVIVES",
        (false, false) => "LOCK_STAYS",
    };
    let [first, again] = uses.map(|it| outcome(&it));
    let text = format!(
        "server_lists:{listed},open:{open},first:{first},again:{again},used:{used},dropped:{dropped}"
    );
    Ok((verdict, text))
}

/// What the holder of a lock does to check it. A reader has no write access.
fn use_handle(file: &File, held: &str) -> Result<(), String> {
    match held {
        LOCK => confirm(file),
        _ => say("metadata", file.metadata().map(drop)),
    }
}

/// Another process that asks for an exclusive lock, and keeps it once it has it.
struct Contender<'p> {
    path: &'p Path,
    holder: Option<Holder>,
}

impl<'p> Contender<'p> {
    fn new(path: &'p Path) -> Self {
        Self { path, holder: None }
    }

    /// Returns the last answer and how long it took. Does nothing once it has the lock.
    fn ask(&mut self, limit: Duration) -> Result<String, String> {
        if self.holder.is_some() {
            return Ok("has_it".to_owned());
        }
        let (holder, text) = ask_until(self.path, limit)?;
        self.holder = holder;
        Ok(text)
    }
}

fn ask_until(path: &Path, limit: Duration) -> Result<(Option<Holder>, String), String> {
    let started = Instant::now();
    loop {
        let (holder, answer) = Holder::start(LOCK, path)?;
        let elapsed = started.elapsed();
        let taken = answer == "taken";
        if taken || elapsed > limit {
            let text = format!("{answer}@{}ms", elapsed.as_millis());
            return Ok((taken.then_some(holder), text));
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
