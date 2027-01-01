//! What docs/format.md says: ids of rules, statements without one, and layouts.

use std::collections::BTreeSet;
use std::fs;

/// A table with the column "Valid".
pub struct Layout {
    pub name: String,
    /// In bytes.
    pub size: usize,
    pub rows: Vec<Row>,
}

pub struct Row {
    pub offset: usize,
    pub size: usize,
    pub name: String,
    pub valid: String,
}

const HEADING: &str = "| Off | Size | Field | Valid |";
/// Of words that say that something is not accepted.
const TRIGGERS: [&str; 3] = ["reject", "refus", "must"];

fn text() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/format.md");
    let text = fs::read_to_string(path).unwrap();
    text.replace("\r\n", "\n")
}

/// What is in brackets: letters and digits only, or a dash.
fn marks(text: &str) -> impl Iterator<Item = &str> {
    let parts = text.split('[').skip(1);
    parts.filter_map(|part| {
        let (mark, rest) = part.split_once(']')?;
        (!rest.starts_with('(') && (mark == "-" || is_id(mark))).then_some(mark)
    })
}

/// A capital letter and a number.
fn is_id(mark: &str) -> bool {
    let Some(number) = mark.strip_prefix(|letter: char| letter.is_ascii_uppercase()) else {
        return false;
    };
    !number.is_empty() && number.bytes().all(|digit| digit.is_ascii_digit())
}

pub fn rule_ids() -> BTreeSet<String> {
    let text = text();
    let ids = marks(&text).filter(|mark| *mark != "-");
    ids.map(str::to_owned).collect()
}

/// Sentences and table rows that say that something is not accepted, but not by which rule.
pub fn unmarked_statements() -> Vec<String> {
    let text = text();
    let statements = text.lines().flat_map(|line| match line.starts_with('|') {
        true => vec![line],
        false => line.split_inclusive(". ").collect(),
    });
    let unmarked = statements.filter(|statement| {
        let words = statement.to_lowercase();
        TRIGGERS.iter().any(|trigger| words.contains(trigger)) && marks(statement).count() == 0
    });
    unmarked.map(str::to_owned).collect()
}

/// In the order of the document. The name and size of each are in bold before the table.
pub fn layouts() -> Vec<Layout> {
    let text = text();
    let mut layouts = Vec::new();
    let mut title = None;
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.starts_with("**") {
            title = parse_title(line);
        }
        if line != HEADING {
            continue;
        }
        let rows = lines.by_ref().skip(1).take_while(|it| it.starts_with('|'));
        let rows = rows.map(parse_row).collect();
        let (name, size) = title.take().expect("a layout has a title");
        layouts.push(Layout { name, size, rows });
    }
    layouts
}

/// Of `**Name (12 bytes)** ...`.
fn parse_title(line: &str) -> Option<(String, usize)> {
    let (title, _) = line.strip_prefix("**")?.split_once("**")?;
    let (name, size) = title.strip_suffix(" bytes)")?.split_once(" (")?;
    Some((name.to_owned(), size.parse().ok()?))
}

fn parse_row(line: &str) -> Row {
    let cells: Vec<_> = line.trim_matches('|').split('|').map(str::trim).collect();
    let [offset, size, name, valid] = cells[..] else {
        panic!("{line}");
    };
    Row {
        offset: offset.parse().unwrap(),
        size: size.parse().unwrap(),
        name: name.to_owned(),
        valid: valid.to_owned(),
    }
}
