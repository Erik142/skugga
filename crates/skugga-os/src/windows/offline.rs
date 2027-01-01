//! The only calls of this crate that change a disk, or what Windows knows about its partitions. The
//! source search knows this file by a purpose of its own.

use std::fs::File;
use std::io;
use std::mem::offset_of;

use windows_sys::Win32::System::Ioctl::{
    DISK_ATTRIBUTE_OFFLINE, IOCTL_DISK_SET_DISK_ATTRIBUTES, IOCTL_DISK_UPDATE_PROPERTIES,
    SET_DISK_ATTRIBUTES,
};

use super::control::request;
use super::disk::attributes;

/// Dismounts the volumes of the disk, and keeps Windows from using them until the disk is brought
/// online, also after a restart. Needs a handle that can read and write. After an error, the disk
/// can be offline.
pub fn take_offline(disk: &File) -> io::Result<()> {
    set(disk, State::Offline)?;
    if is_online(disk)? {
        return Err(io::Error::other("the disk is still online"));
    }
    Ok(())
}

/// Lets Windows use the volumes of the disk again, also after a restart. Needs a handle that can
/// read and write. Succeeds if the disk is online afterwards, whatever Windows said to the change.
pub fn bring_online(disk: &File) -> io::Result<()> {
    let changed = set(disk, State::Online);
    if is_online(disk)? {
        return Ok(());
    }
    changed?;
    Err(io::Error::other("the disk is still offline"))
}

pub fn is_online(disk: &File) -> io::Result<bool> {
    Ok(attributes(disk)? & DISK_ATTRIBUTE_OFFLINE == 0)
}

/// Makes Windows read the partition table of the disk again, for one that was written as plain
/// content. Changes nothing on the disk.
pub fn reread_table(disk: &File) -> io::Result<()> {
    request(disk, IOCTL_DISK_UPDATE_PROPERTIES, &[]).map(drop)
}

#[derive(Clone, Copy)]
enum State {
    Offline,
    Online,
}

fn set(disk: &File, state: State) -> io::Result<()> {
    request(disk, IOCTL_DISK_SET_DISK_ATTRIBUTES, &set_request(state)?).map(drop)
}

/// A `SET_DISK_ATTRIBUTES` that changes nothing but the offline flag.
fn set_request(state: State) -> io::Result<[u32; SET_ATTRIBUTES_WORDS]> {
    let size = u32::try_from(size_of::<SET_DISK_ATTRIBUTES>()).map_err(io::Error::other)?;
    let offline = u32::try_from(DISK_ATTRIBUTE_OFFLINE).map_err(io::Error::other)?;
    let value = match state {
        State::Offline => offline,
        State::Online => 0,
    };
    let mut request = [0; SET_ATTRIBUTES_WORDS];
    for (at, value) in [
        (offset_of!(SET_DISK_ATTRIBUTES, Version), size),
        (offset_of!(SET_DISK_ATTRIBUTES, Persist), 1),
        // The lower half of each.
        (offset_of!(SET_DISK_ATTRIBUTES, Attributes), value),
        (offset_of!(SET_DISK_ATTRIBUTES, AttributesMask), offline),
    ] {
        request[at / size_of::<u32>()] = value;
    }
    Ok(request)
}

const SET_ATTRIBUTES_WORDS: usize = size_of::<SET_DISK_ATTRIBUTES>() / size_of::<u32>();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_request_changes_only_the_offline_flag() {
        // Version, persist, attributes, mask of attributes, reserved.
        let expected = [40, 1, 1, 0, 1, 0, 0, 0, 0, 0];
        assert_eq!(set_request(State::Offline).unwrap(), expected);
        let expected = [40, 1, 0, 0, 1, 0, 0, 0, 0, 0];
        assert_eq!(set_request(State::Online).unwrap(), expected);
    }
}
