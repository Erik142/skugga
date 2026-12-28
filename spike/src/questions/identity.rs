//! Q8: whether one file has one identity through two shares.

use std::fs;
use std::path::Path;

use crate::place::{self, SHARES};
use crate::programs;
use crate::report::{Facts, outcome, say};
use crate::win::{self, Identity};

/// PASS: volume and file id are the same through both shares and for a hard link, and another
/// file has another one. FAIL: AC-24 cannot be met by identity.
pub fn through_two_shares(directory: &Path, facts: &mut Facts) -> Result<String, String> {
    say("file", fs::write(directory.join("file"), "x"))?;
    say("copy", fs::write(directory.join("copy"), "x"))?;
    let link = directory.join("link");
    say("hard link", fs::hard_link(directory.join("file"), link))?;
    let first = place::share(SHARES[0], directory)?;
    let second = place::share(SHARES[1], directory)?;

    let mut ask = |name: &str, path: &Path| {
        let path_text = path.display().to_string();
        let output = programs::run("fsutil", &["file", "queryfileid", &path_text]);
        let id = output.and_then(|text| {
            let id = text.split_whitespace().find(|word| word.starts_with("0x"));
            id.map(str::to_owned).ok_or(text)
        });
        let id = id.unwrap_or_else(|error| outcome::<()>(&Err(error)));
        let identity = say("FileIdInfo", win::identity(path));
        let text = identity.as_ref().map_or_else(Clone::clone, describe);
        facts.note(name, format!("{text},fsutil:{id}"));
        identity.ok()
    };
    let local = ask("local", &directory.join("file"));
    let one = ask("first_share", &first.join("file"));
    let other = ask("second_share", &second.join("file"));
    let link = ask("link_through_second_share", &second.join("link"));
    let copy = ask("copy_through_second_share", &second.join("copy"));

    facts.note("local_equals_share", local.is_some() && local == one);
    let given = one.is_some_and(|it| it.file != [0, 0]);
    let equal = given && one == other && one == link;
    let passes = equal && copy.is_some() && copy != one;
    Ok(if passes { "PASS" } else { "FAIL" }.to_owned())
}

fn describe(identity: &Identity) -> String {
    let [low, high] = identity.file;
    format!("volume:{:x},id:{high:016x}{low:016x}", identity.volume)
}
