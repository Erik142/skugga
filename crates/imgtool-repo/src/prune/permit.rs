//! The decision whether a pack may be deleted, which is made here and nowhere else.

use std::time::Duration;

use imgtool_format::header::ObjectId;

/// How long a pack stays after it was listed in a tombstone. A writer that lost its lock without
/// noticing must have ended by then. There is no option for it on purpose.
const GRACE: Duration = Duration::from_secs(72 * 60 * 60);

/// What is known about a pack, found out in this run while both locks are held.
#[derive(Debug, Clone, Copy)]
pub(super) struct Facts {
    /// The age of the oldest readable tombstone that lists the pack.
    pub(super) age: Option<Duration>,
    /// Whether a kept copy is in the pack.
    pub(super) is_in_use: bool,
    /// Whether the kept copy of each live blob in the pack was read and is intact.
    pub(super) is_replaced: bool,
}

/// Why a pack stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeepReason {
    NoTombstone,
    TooYoung,
    InUse,
    /// Something in it may be needed.
    InDoubt,
}

/// Allows to delete one pack. Only [`decide`](Self::decide) can create it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Permit(ObjectId);

impl Permit {
    pub(super) fn decide(pack: ObjectId, facts: &Facts) -> Result<Self, KeepReason> {
        let age = facts.age.ok_or(KeepReason::NoTombstone)?;
        if age < GRACE {
            return Err(KeepReason::TooYoung);
        }
        if facts.is_in_use {
            return Err(KeepReason::InUse);
        }
        if !facts.is_replaced {
            return Err(KeepReason::InDoubt);
        }
        Ok(Self(pack))
    }

    pub(crate) const fn pack(&self) -> ObjectId {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_condition_must_hold() {
        let pack = ObjectId::from_bytes([1; 16]);
        let met = Facts {
            age: Some(Duration::from_secs(72 * 3600)),
            is_in_use: false,
            is_replaced: true,
        };
        assert_eq!(Permit::decide(pack, &met), Ok(Permit(pack)));
        let just_below = Duration::from_secs(72 * 3600) - Duration::from_nanos(1);
        let cases = [
            (Facts { age: None, ..met }, KeepReason::NoTombstone),
            (
                Facts {
                    age: Some(just_below),
                    ..met
                },
                KeepReason::TooYoung,
            ),
            (
                Facts {
                    is_in_use: true,
                    ..met
                },
                KeepReason::InUse,
            ),
            (
                Facts {
                    is_replaced: false,
                    ..met
                },
                KeepReason::InDoubt,
            ),
        ];
        for (facts, reason) in cases {
            assert_eq!(Permit::decide(pack, &facts), Err(reason), "{facts:?}");
        }
    }
}
