//! Making values printable.

use std::error::Error;

/// Replaces control characters, C0, DEL and C1, with escapes such as `\n` and `\u{1b}`, so that
/// text from images, paths and repositories cannot steer a terminal or add lines. The same goes
/// for characters that reorder text or are invisible, which can make a path look like another.
pub(crate) fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || is_deceptive(c) {
            escaped.extend(c.escape_default());
        } else {
            escaped.push(c);
        }
    }
    escaped
}

/// Controls for the direction of text, characters without width, and line separators.
const fn is_deceptive(c: char) -> bool {
    matches!(
        c,
        '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}'
    )
}

/// The message of an error, followed by those of its causes.
pub(crate) fn with_causes(error: &dyn Error) -> String {
    let mut message = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        message = format!("{message}: {error}");
        cause = error.source();
    }
    message
}

/// Unix seconds as in `2026-12-24T10:11:12Z`.
pub(crate) fn utc(seconds: u64) -> String {
    let (year, month, day) = date(seconds / 86_400);
    let time = seconds % 86_400;
    let (hour, minute, second) = (time / 3600, time / 60 % 60, time % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Year, month and day of a day counted from 1970-01-01, after Howard Hinnant's
/// `civil_from_days`. No step can overflow for any day that `u64` seconds reach.
fn date(days: u64) -> (u64, u64, u64) {
    // Counted from 0000-03-01, so that a leap day is the last day of a year.
    let days = days + 719_468;
    let (era, day_of_era) = (days / 146_097, days % 146_097);
    let leap_days = day_of_era / 1460 - day_of_era / 36_524 + day_of_era / 146_096;
    let year_of_era = (day_of_era - leap_days) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    // 0 is March.
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let year = era * 400 + year_of_era;
    if month < 10 {
        (year, month + 3, day)
    } else {
        (year + 1, month - 9, day)
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    #[test]
    fn escapes_what_steers_or_hides_text_and_nothing_else() {
        let cases = [
            ("plain \\ 'text' \"ü€\"", "plain \\ 'text' \"ü€\""),
            ("\0\t\n\r", "\\u{0}\\t\\n\\r"),
            ("\x1b[1m\x1f ", "\\u{1b}[1m\\u{1f} "),
            ("~\x7f\u{80}\u{9f}\u{a0}", "~\\u{7f}\\u{80}\\u{9f}\u{a0}"),
            // Neighbours of the escaped ranges, and text that runs from right to left.
            (
                "\u{61b}\u{200a}\u{2010}\u{2027}\u{202f}\u{205f}\u{2070}\u{5d0}",
                "\u{61b}\u{200a}\u{2010}\u{2027}\u{202f}\u{205f}\u{2070}\u{5d0}",
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(escape(text), expected, "{text:?}");
        }
        let bidi = "\u{61c}\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\
                    \u{2066}\u{2067}\u{2068}\u{2069}";
        let zero_width = "\u{180e}\u{200b}\u{200c}\u{200d}\u{2060}\u{feff}";
        for c in [bidi, zero_width, "\u{2028}\u{2029}"].concat().chars() {
            let expected = format!("a\\u{{{:x}}}b", u32::from(c));
            assert_eq!(escape(&format!("a{c}b")), expected);
        }
    }

    #[test]
    fn formats_times_in_utc() {
        let cases = [
            (0, "1970-01-01T00:00:00Z"),
            (86_399, "1970-01-01T23:59:59Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (951_868_800, "2000-03-01T00:00:00Z"),
            (1_735_689_599, "2024-12-31T23:59:59Z"),
            (1_798_106_472, "2026-12-24T10:01:12Z"),
            (4_107_542_400, "2100-03-01T00:00:00Z"),
        ];
        for (seconds, expected) in cases {
            assert_eq!(utc(seconds), expected, "{seconds}");
        }
        // A manifest may claim any time.
        assert!(utc(u64::MAX).ends_with('Z'));
    }

    #[test]
    fn appends_the_causes_of_an_error() {
        let source = io::Error::other("unmount it");
        let error = imgtool_engine::Error::Source { offset: 7, source };
        assert_eq!(
            with_causes(&error),
            "reading the source at offset 7 failed: unmount it"
        );
    }
}
