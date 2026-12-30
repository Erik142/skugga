//! Names of the Windows kernel, turned into paths that can be opened.

/// Where a file or a volume lies, by the form of its name.
#[derive(Debug, PartialEq)]
pub enum Place {
    /// The device of its volume.
    Volume(String),
    /// Its volume has to be looked up.
    Path(String),
}

/// `\Device\HarddiskVolume1` and files on it have no other name if the volume has no letter.
pub fn place(name: &str) -> Place {
    if let Some(rest) = name.strip_prefix(r"\Device\") {
        let device = rest.split('\\').next().unwrap_or(rest);
        return Place::Volume(format!(r"\\?\GLOBALROOT\Device\{device}"));
    }
    Place::Path(name.strip_prefix(r"\??\").unwrap_or(name).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_names_become_paths() {
        let volume = |it: &str| Place::Volume(it.to_owned());
        let path = |it: &str| Place::Path(it.to_owned());
        for (name, expected) in [
            (
                r"\Device\HarddiskVolume1",
                volume(r"\\?\GLOBALROOT\Device\HarddiskVolume1"),
            ),
            (
                r"\Device\HarddiskVolume3\pagefile.sys",
                volume(r"\\?\GLOBALROOT\Device\HarddiskVolume3"),
            ),
            (r"\??\C:\pagefile.sys", path(r"C:\pagefile.sys")),
            (r"D:\pagefile.sys", path(r"D:\pagefile.sys")),
        ] {
            assert_eq!(place(name), expected, "{name}");
        }
    }
}
