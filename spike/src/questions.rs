//! One function per question. Each returns its verdict, or an error if it found no answer.

mod blocked;
mod closed;
mod flush;
mod identity;
mod images;
mod lost_share;
mod shares;

use std::path::Path;
use std::time::Duration;

use crate::report::Facts;

type Question = fn(&Path, &mut Facts) -> Result<String, String>;

const fn minutes(count: u64) -> Duration {
    Duration::from_secs(60 * count)
}

/// Name, time limit and function.
pub const QUESTIONS: &[(&str, Duration, Question)] = &[
    ("Q1", minutes(6), flush::on_ntfs),
    ("Q2", minutes(3), flush::on_a_share),
    ("Q3", minutes(4), shares::locks_exclude),
    ("Q4", minutes(30), closed::write_on_a_closed_handle),
    ("Q5", minutes(8), closed::query_on_a_closed_handle),
    ("Q6", minutes(10), lost_share::listing_steps),
    ("Q7", minutes(6), blocked::rename_delete_and_full),
    ("Q8", minutes(2), identity::through_two_shares),
    ("Q9", minutes(6), images::disk_and_links),
];
