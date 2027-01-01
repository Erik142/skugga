//! Fields with a fixed set of values. Values not listed here are refused.

use crate::FormatError;

/// Defines enums whose variants are stored as the given codes.
macro_rules! coded_enums {
    ($(
        $(#[$doc:meta])*
        $name:ident: $repr:ident { $($(#[$variant_doc:meta])* $variant:ident = $code:literal,)+ }
    )+) => {$(
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr($repr)]
        pub enum $name {
            $($(#[$variant_doc])* $variant = $code,)+
        }

        impl $name {
            pub(super) const fn code(self) -> $repr {
                self as $repr
            }

            pub(super) const fn from_code(code: $repr) -> Result<Self, FormatError> {
                match code {
                    $($code => Ok(Self::$variant),)+
                    _ => Err(FormatError::corrupt(concat!(
                        "unlisted value for ",
                        stringify!($name)
                    ))),
                }
            }
        }
    )+};
}

coded_enums! {
    /// What was backed up. 2 is reserved for a single volume.
    SourceKind: u8 {
        Disk = 1,
        /// An image file of a disk. It follows all rules of a disk.
        ImageFile = 3,
    }

    /// 0 is reserved for the backup of a single volume, which has no partition table.
    PartitionStyle: u8 {
        Gpt = 1,
    }

    /// Which part of the partition table a raw extent holds.
    ExtentRole: u32 {
        /// Protective MBR, primary GPT header and entries.
        Primary = 1,
        /// Backup GPT.
        Backup = 2,
    }

    /// Which sectors of a stream are stored.
    StreamContent: u8 {
        AllSectors = 1,
        UsedUnits = 2,
        /// The partition is recorded without its content.
        NotStored = 3,
    }

    /// How the source was kept from changing while it was read.
    Consistency: u8 {
        NotApplicable = 0,
        Vss = 1,
        Locked = 2,
        /// Two reads gave the same bytes.
        StableRead = 3,
        /// Size and modification time of the image file did not change during the backup.
        UnchangedFile = 4,
    }

    /// Encryption of the source. The stored data is always decrypted.
    Encryption: u8 {
        None = 0,
        BitLocker = 1,
        Unknown = 255,
    }

    FileSystem: u8 {
        Unknown = 0,
        Ntfs = 1,
        Fat = 2,
    }

    /// Why used units were left out of a backup.
    OmitReason: u32 {
        PageFile = 1,
        Hibernation = 2,
        SwapFile = 3,
        ShadowStorage = 4,
    }
}
