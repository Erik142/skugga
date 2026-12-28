//! How answers are printed.

use std::fmt;
use std::io;

/// What a question found out so far. Each fact is also printed at once, in case the question
/// does not end.
#[derive(Default)]
pub struct Facts(Vec<String>);

impl Facts {
    pub fn note(&mut self, name: &str, value: impl fmt::Display) {
        let fact = format!("{name}={value}");
        println!("{fact}");
        self.0.push(fact);
    }
}

impl fmt::Display for Facts {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0.join(" "))
    }
}

/// `ok`, or the error as `<OS error code>(<ErrorKind>)`.
pub fn code<T>(result: &io::Result<T>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(error) => error_code(error),
    }
}

pub fn error_code(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => format!("{code}({:?})", error.kind()),
        None => format!("no-code({error})"),
    }
}

/// Turns an error into text that says what failed.
pub fn say<T>(what: &str, result: io::Result<T>) -> Result<T, String> {
    result.map_err(|error| format!("{what}: {}", error_code(&error)))
}

/// `ok`, or the text of the error.
pub fn outcome<T>(result: &Result<T, String>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(error) => format!("[{error}]"),
    }
}
