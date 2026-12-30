//! How answers are printed: `Q<n> | <object> | <query> | access <needed> | <answer or error>`.

use std::collections::BTreeSet;
use std::{fmt, io};

/// Named values from one or more queries. A name can occur more than once.
#[derive(Debug, Default)]
pub struct Facts(Vec<(&'static str, String)>);

impl Facts {
    pub fn add(&mut self, name: &'static str, value: impl fmt::Display) {
        self.0.push((name, value.to_string()));
    }

    pub fn with(mut self, name: &'static str, value: impl fmt::Display) -> Self {
        self.add(name, value);
        self
    }

    pub fn append(&mut self, mut other: Self) {
        self.0.append(&mut other.0);
    }

    /// The different values with this name. One value means that all queries agree.
    pub fn values(&self, name: &str) -> String {
        let named = self.0.iter().filter(|(it, _)| *it == name);
        let values: BTreeSet<&str> = named.map(|(_, value)| value.as_str()).collect();
        match values.len() {
            0 => "unknown".to_owned(),
            _ => values
                .into_iter()
                .collect::<Vec<_>>()
                .join(" DIFFERS FROM "),
        }
    }
}

impl fmt::Display for Facts {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let facts = self.0.iter().map(|(name, value)| format!("{name}={value}"));
        out.write_str(&facts.collect::<Vec<_>>().join(" "))
    }
}

/// `ok` and the value, or the error.
pub fn outcome<T: fmt::Display>(result: &io::Result<T>) -> String {
    match result {
        Ok(value) => format!("ok {value}"),
        Err(error) => error_text(error),
    }
}

/// `ok`, or the error.
pub fn done<T>(result: &io::Result<T>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(error) => error_text(error),
    }
}

/// `error <decimal> (<hexadecimal>) <text of Windows>`
pub fn error_text(error: &io::Error) -> String {
    let text = error.to_string().replace(['\r', '\n'], " ");
    match error.raw_os_error() {
        Some(code) => format!("error {0} (0x{0:08X}) {text}", code.cast_unsigned()),
        None => format!("error without code: {text}"),
    }
}

/// Turns an error into text that says what failed.
pub fn say<T>(what: &str, result: io::Result<T>) -> Result<T, String> {
    result.map_err(|error| format!("{what}: {}", error_text(&error)))
}

/// Prints each line of what a program said, or its error.
pub fn print_output(prefix: &str, result: &Result<String, String>) {
    match result {
        Ok(output) => output
            .lines()
            .for_each(|line| println!("{prefix} | {line}")),
        Err(error) => println!("{prefix} | FAILED {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn different_values_are_shown() {
        let facts = Facts::default().with("size", 1).with("size", 1);
        assert_eq!(facts.values("size"), "1");
        assert_eq!(facts.with("size", 2).values("size"), "1 DIFFERS FROM 2");
        assert_eq!(Facts::default().values("size"), "unknown");
    }

    #[test]
    fn a_code_above_the_signed_range_is_readable() {
        let error = io::Error::from_raw_os_error(0xC03A_0015_u32.cast_signed());
        assert!(error_text(&error).starts_with("error 3225026581 (0xC03A0015) "));
    }
}
