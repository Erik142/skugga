//! Words for where bytes may come from that a backup should not hold.

use std::ops::Range;

/// How many groups are printed at once.
const PRINTED: usize = 40;

/// Names all of `known` that have the same bytes.
pub fn likeness(bytes: &[u8], known: &[(&str, &[u8])]) -> String {
    let mut names = Vec::new();
    if let Some((first, _)) = bytes
        .split_first()
        .filter(|(first, rest)| rest.iter().all(|it| it == *first))
    {
        names.push(format!("all {first:#04x}"));
    }
    let same = known.iter().filter(|(_, content)| *content == bytes);
    names.extend(same.map(|(name, _)| format!("as {name}")));
    match names.is_empty() {
        true => "as nothing known".to_owned(),
        false => names.join(", "),
    }
}

/// Joins consecutive units of which the same is said. They come in ascending order.
pub fn grouped(said: impl IntoIterator<Item = (u64, String)>) -> Vec<(Range<u64>, String)> {
    let mut groups: Vec<(Range<u64>, String)> = Vec::new();
    for (unit, text) in said {
        match groups.last_mut() {
            Some((units, last)) if units.end == unit && *last == text => units.end += 1,
            _ => groups.push((unit..unit + 1, text)),
        }
    }
    groups
}

/// A line for each group, and the number of those that were left out.
pub fn lines(said: impl IntoIterator<Item = (u64, String)>) -> String {
    let groups = grouped(said);
    let line = |(units, text): &(Range<u64>, String)| {
        let count = units.end - units.start;
        format!("\n    {count} units {units:?}: {text}")
    };
    let mut lines: String = groups.iter().take(PRINTED).map(line).collect();
    if let Some(more @ 1..) = groups.len().checked_sub(PRINTED) {
        lines.push_str(&format!("\n    and {more} more groups"));
    }
    lines
}

/// Says from how far away the content of `unit` is, so that a copied range gets one text.
pub fn distance(unit: u64, origin: Option<u64>) -> String {
    match origin {
        None => "no unit of the first read".to_owned(),
        Some(origin) if origin < unit => format!("the unit {} before", unit - origin),
        Some(origin) => format!("the unit {} after", origin - unit),
    }
}
