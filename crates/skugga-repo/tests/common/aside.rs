//! Another ledger in the place of the real one, for tests of the guard.

use std::fs;
use std::io::{self, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use skugga_guard::ledger::NAME;

use super::{Harness, Making, expect_cleaned_up, explain};

impl Harness {
    /// Takes the ledger away until the result is dropped, which must be before the images are.
    /// Only for tests of the guard.
    pub fn set_ledger_aside(&self) -> Result<LedgerAside<'_>, String> {
        let place = self.directory.join(NAME);
        let real = self.directory.join("ledger.aside");
        explain("the ledger", fs::rename(&place, &real))?;
        Ok(LedgerAside {
            making: self.making,
            place,
            real,
            harness: PhantomData,
        })
    }
}

/// Puts the real ledger back when it is dropped, also by a panic.
pub struct LedgerAside<'a> {
    making: Making,
    place: PathBuf,
    real: PathBuf,
    /// No other test may use the ledger meanwhile.
    harness: PhantomData<&'a Harness>,
}

impl LedgerAside<'_> {
    /// Where the ledger belongs. Nothing is there at first.
    pub fn place(&self) -> &Path {
        &self.place
    }

    /// Where the real ledger is meanwhile.
    pub fn real(&self) -> &Path {
        &self.real
    }

    /// Puts a file with the rights of a ledger in its place.
    pub fn put(&self, content: &[u8]) -> Result<(), String> {
        self.clear()?;
        let mut file = explain("another ledger", (self.making.file)(&self.place))?;
        explain("another ledger", file.write_all(content))
    }

    /// Removes what is in the place of the ledger.
    pub fn clear(&self) -> Result<(), String> {
        match fs::remove_file(&self.place) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                Err(format!("another ledger: {error}"))
            }
            _ => Ok(()),
        }
    }
}

impl Drop for LedgerAside<'_> {
    fn drop(&mut self) {
        let restored = self.clear().and_then(|()| {
            let renamed = fs::rename(&self.real, &self.place);
            explain("the ledger stays set aside", renamed)
        });
        expect_cleaned_up(restored);
    }
}
