//! What a restore does if it has no right to look at a part of the repository.

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Without the right to list a directory, and without the right to look at what is in it.
#[cfg(unix)]
pub fn assert_refused_without_rights(packs: &Path, assert_not_accepted: &dyn Fn(&str)) {
    for mode in [0o300, 0o600] {
        fs::set_permissions(packs, Permissions::from_mode(mode)).unwrap();
        let is_effective = fs::read_dir(packs).is_err() || fs::metadata(packs.join(".")).is_err();
        if is_effective {
            assert_not_accepted(&format!("mode {mode:o}"));
        } else {
            println!("NOT APPLICABLE: this user may read everything");
        }
        fs::set_permissions(packs, Permissions::from_mode(0o700)).unwrap();
    }
}

#[cfg(unix)]
/// A place that cannot be read is named.
pub fn assert_blamed_if_unreadable(place: &Path, assert_blamed: &dyn Fn(&Path)) {
    fs::set_permissions(place, Permissions::from_mode(0o0)).unwrap();
    if fs::read_dir(place).is_err() {
        assert_blamed(place);
    } else {
        println!("NOT APPLICABLE: this user may read everything");
    }
    fs::set_permissions(place, Permissions::from_mode(0o700)).unwrap();
}
