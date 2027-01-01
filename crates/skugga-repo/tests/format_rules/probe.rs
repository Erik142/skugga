//! Tries the values of a field in samples.

use skugga_format::FormatError;

use super::common::fixture::gpt_builder::put;
use super::edit::body;
use super::samples::Sample;
use super::values::{Valid, candidates, to_number};

pub struct Layout {
    pub name: &'static str,
    pub fields: Vec<Field>,
}

pub struct Field {
    pub offset: usize,
    pub size: usize,
    pub name: &'static str,
    /// As in format.md.
    pub valid: &'static str,
    pub probes: Vec<Probe>,
}

/// Where a layout is in a sample.
#[derive(Clone)]
pub struct Place {
    sample: Sample,
    bytes: Vec<u8>,
    start: usize,
    /// The bytes have their checksum, which stays as it is.
    is_file: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Valid,
    Unsupported,
    Corrupt,
    /// The caller is blamed for what is in a file.
    Misjudged,
}

impl Outcome {
    const fn of(read: Result<(), FormatError>) -> Self {
        match read {
            Ok(()) => Self::Valid,
            Err(FormatError::Unsupported { .. }) => Self::Unsupported,
            Err(FormatError::Corrupt { .. }) => Self::Corrupt,
            Err(FormatError::InvalidArgument { .. }) => Self::Misjudged,
        }
    }
}

type Change = Box<dyn Fn(&mut Vec<u8>, &[u8])>;

/// What a field may be in one place.
pub struct Probe {
    place: Place,
    valid: Valid,
    /// Refused, but not as damage.
    unsupported: Valid,
    /// Sets the field and what has to fit it, if that is more than its own bytes.
    change: Option<Change>,
}

impl Place {
    pub const fn new(sample: Sample, bytes: Vec<u8>, start: usize) -> Self {
        Self {
            sample,
            bytes,
            start,
            is_file: false,
        }
    }

    pub fn of(sample: Sample, start: usize) -> Self {
        Self::new(sample, sample.content(), start)
    }

    pub fn in_file(sample: Sample, from_end: usize) -> Self {
        let bytes = sample.seal(sample.content());
        let start = bytes.len() - from_end;
        Self {
            is_file: true,
            ..Self::new(sample, bytes, start)
        }
    }

    pub fn is(&self, valid: Valid) -> Probe {
        Probe {
            place: self.clone(),
            valid,
            unsupported: Valid::OneOf(vec![]),
            change: None,
        }
    }

    pub fn one_of(&self, values: &[u64]) -> Probe {
        self.is(Valid::OneOf(values.to_vec()))
    }
}

impl Probe {
    pub fn unsupported(self, unsupported: Valid) -> Self {
        Self {
            unsupported,
            ..self
        }
    }

    pub fn by(self, change: impl Fn(&mut Vec<u8>, u64) + 'static) -> Self {
        self.by_bytes(move |content, value| change(content, to_number(value)))
    }

    pub fn by_bytes(self, change: impl Fn(&mut Vec<u8>, &[u8]) + 'static) -> Self {
        Self {
            change: Some(Box::new(change)),
            ..self
        }
    }

    /// A field at this offset takes exactly the values that it may have.
    fn check(&self, name: &str, (offset, size): (usize, usize)) {
        let place = &self.place;
        let at = place.start + offset;
        let current = &place.bytes[at..at + size];
        for value in candidates(current, [&self.valid, &self.unsupported]) {
            let outcome = Outcome::of(place.sample.read(&self.file_with(at, &value)));
            let expected = self.expected(&value, current);
            assert_eq!(
                outcome, expected,
                "{name} = {value:x?} in {:?}",
                place.sample
            );
        }
    }

    /// The sample with this value at a position.
    fn file_with(&self, at: usize, value: &[u8]) -> Vec<u8> {
        let mut bytes = self.place.bytes.clone();
        match &self.change {
            Some(change) => change(&mut bytes, value),
            None => put(&mut bytes, at, value),
        }
        if self.place.is_file {
            bytes
        } else {
            self.place.sample.seal(bytes)
        }
    }

    fn expected(&self, value: &[u8], current: &[u8]) -> Outcome {
        if self.valid.accepts(value, current) {
            Outcome::Valid
        } else if self.unsupported.accepts(value, current) {
            Outcome::Unsupported
        } else {
            Outcome::Corrupt
        }
    }
}

impl Field {
    pub const fn new(
        (offset, size): (usize, usize),
        name: &'static str,
        valid: &'static str,
        probes: Vec<Probe>,
    ) -> Self {
        Self {
            offset,
            size,
            name,
            valid,
            probes,
        }
    }

    /// With the same valid values in each place.
    pub fn same(
        range: (usize, usize),
        name: &'static str,
        text: &'static str,
        (places, valid): (&[Place], Valid),
    ) -> Self {
        let probes = places.iter().map(|place| place.is(valid.clone()));
        Self::new(range, name, text, probes.collect())
    }

    /// Only what the sample has, because it has to fit something else.
    pub fn current(
        range: (usize, usize),
        name: &'static str,
        text: &'static str,
        places: &[Place],
    ) -> Self {
        Self::same(range, name, text, (places, Valid::Current))
    }

    pub fn any(range: (usize, usize), name: &'static str, places: &[Place]) -> Self {
        Self::same(range, name, "Any", (places, Valid::Any))
    }

    pub fn reserved(range: (usize, usize), places: &[Place]) -> Self {
        Self::same(range, "Reserved", "0", (places, Valid::OneOf(vec![0])))
    }
    /// `layout` is the name of the one it is in.
    pub fn check_values(&self, layout: &str) {
        let name = format!("{layout}: {}", self.name);
        assert!(!self.probes.is_empty(), "{name}");
        for probe in &self.probes {
            probe.check(&name, (self.offset, self.size));
        }
    }
}

/// The body of a section in a sample.
pub fn in_section(sample: Sample, bytes: Vec<u8>, at: (u16, usize)) -> Place {
    let start = body(&bytes, at).start;
    Place::new(sample, bytes, start)
}
