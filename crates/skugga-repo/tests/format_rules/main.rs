//! Each rule and each field of docs/format.md against the parsers (format-freeze FR-05, FR-13).

#[path = "../common/mod.rs"]
mod common;
mod document;
mod edit;
mod fields;
mod file_rules;
mod manifest_fields;
mod manifest_rules;
mod pack_fields;
mod pack_samples;
mod probe;
mod rules;
mod samples;
mod stream_fields;
mod table_rules;
mod values;

use std::collections::BTreeSet;

use document::Layout as Described;
use probe::Layout;
use rules::Rule;
use samples::Sample;

/// format-freeze AC-08.
#[test]
fn rules_and_tests_match() {
    let rules: Vec<&Rule> = rules::all().collect();
    let tested: BTreeSet<_> = rules.iter().map(|rule| rule.id.to_owned()).collect();
    assert_eq!(tested.len(), rules.len(), "an id has two tests");
    assert_eq!(document::rule_ids(), tested);
    assert_eq!(document::unmarked_statements(), Vec::<String>::new());

    for sample in Sample::ALL {
        let file = sample.seal(sample.content());
        assert_eq!(sample.read(&file), Ok(()), "{sample:?}");
    }
    for rule in rules {
        let read = rule.sample.read(&rule.broken_file());
        assert_eq!(read, Err(rule.error), "{}", rule.id);
    }
}

/// format-freeze AC-11.
#[test]
fn every_field_has_defined_values() {
    let described = document::layouts();
    let layouts: Vec<Layout> = fields::layouts();
    let names = |names: Vec<&str>| names.join("\n");
    assert_eq!(
        names(described.iter().map(|it| &*it.name).collect()),
        names(layouts.iter().map(|it| it.name).collect())
    );
    for (layout, described) in layouts.iter().zip(&described) {
        assert_same_fields(layout, described);
        for field in &layout.fields {
            field.check_values(layout.name);
        }
    }
}

/// Also that the fields have each byte once.
fn assert_same_fields(layout: &Layout, described: &Described) {
    let name = layout.name;
    let mut end = 0;
    for (field, row) in layout.fields.iter().zip(&described.rows) {
        assert_eq!(field.offset, end, "{name}: {}", field.name);
        end += field.size;
        let listed = (field.offset, field.size, field.name, field.valid);
        let described = (row.offset, row.size, &*row.name, &*row.valid);
        assert_eq!(listed, described, "{name}");
    }
    assert_eq!(layout.fields.len(), described.rows.len(), "{name}");
    assert_eq!(end, described.size, "{name}");
}
