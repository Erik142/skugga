//! Which values of a field are valid, and which ones to try.

use std::collections::BTreeSet;

/// Numbers up to this are tried for every field, and so is every value of a single byte.
const SMALL: u64 = 64;

#[derive(Clone)]
pub enum Valid {
    Any,
    /// Only what the sample has.
    Current,
    OneOf(Vec<u64>),
    AllBut(u64),
    /// Multiples of `step` from `min` to `max`.
    Multiples {
        step: u64,
        min: u64,
        max: u64,
    },
    /// From the first to the last.
    PowersOfTwo(u64, u64),
}

impl Valid {
    pub const fn range(min: u64, max: u64) -> Self {
        Self::Multiples { step: 1, min, max }
    }

    pub fn accepts(&self, value: &[u8], current: &[u8]) -> bool {
        let number = || to_number(value);
        match self {
            Self::Any => true,
            Self::Current => value == current,
            Self::OneOf(values) => values.iter().any(|it| *it == number()),
            Self::AllBut(refused) => number() != *refused,
            Self::Multiples { step, min, max } => {
                (*min..=*max).contains(&number()) && number().is_multiple_of(*step)
            }
            Self::PowersOfTwo(min, max) => {
                (*min..=*max).contains(&number()) && number().is_power_of_two()
            }
        }
    }

    /// Values at the limits. Those next to them are tried too.
    fn limits(&self) -> Vec<u64> {
        match self {
            Self::Any | Self::Current => vec![],
            Self::OneOf(values) => values.clone(),
            Self::AllBut(refused) => vec![*refused],
            Self::Multiples { step, min, max } => {
                vec![
                    min.saturating_sub(*step),
                    *min,
                    *max,
                    max.saturating_add(*step),
                ]
            }
            Self::PowersOfTwo(min, max) => vec![min / 2, *min, *max, max * 2],
        }
    }
}

/// Of at most 8 bytes.
pub fn to_number(value: &[u8]) -> u64 {
    let mut bytes = [0; 8];
    bytes[..value.len()].copy_from_slice(value);
    u64::from_le_bytes(bytes)
}

/// Values for a field: those around each limit, each bit alone, and the current value with each
/// bit changed.
pub fn candidates(current: &[u8], valid: [&Valid; 2]) -> BTreeSet<Vec<u8>> {
    let size = current.len();
    let mut values = BTreeSet::from([current.to_vec(), vec![0; size], vec![0xff; size]]);
    for bit in 0..8 * size {
        for base in [current, &vec![0; size]] {
            let mut value = base.to_vec();
            value[bit / 8] ^= 1 << (bit % 8);
            values.insert(value);
        }
    }
    if size <= 8 {
        let max = u64::MAX >> (64 - 8 * size);
        let limits = valid.into_iter().flat_map(Valid::limits);
        let powers = (0..8 * size).map(|bit| 1 << bit);
        let centers = limits.chain(powers).chain([to_number(current)]);
        let around = centers.flat_map(|it| [it.saturating_sub(1), it, it.saturating_add(1)]);
        let small = 0..=if size == 1 { max } else { SMALL };
        let numbers = around.chain(small).filter(|number| *number <= max);
        values.extend(numbers.map(|number| number.to_le_bytes()[..size].to_vec()));
    }
    values
}
