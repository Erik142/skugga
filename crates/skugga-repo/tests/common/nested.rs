//! An image that lies on the volume of another image of the same test. That volume is mounted to a
//! folder in the directory of the harness, so that the harness still makes images only there.

use super::*;

/// In the directory of the harness.
const FOLDER: &str = "volume";

impl Harness {
    /// Like [`Self::create`], with room for another image or a snapshot on its volume.
    pub fn create_large(&self, name: &str) -> Result<Vhdx<'_>, String> {
        let vhdx = self.name_image(name)?;
        self.machine.run(Request::CreateLarge(&vhdx.image))?;
        self.record(&vhdx)?;
        Ok(vhdx)
    }

    /// Like [`Self::create`], with another size, and with logical sectors of 512 or 4096 bytes.
    pub fn create_sized(&self, name: &str, gib: u32, sector_size: u32) -> Result<Vhdx<'_>, String> {
        let vhdx = self.name_image(name)?;
        let image = &vhdx.image;
        self.machine.run(Request::CreateSized {
            image,
            gib,
            sector_size,
        })?;
        self.record(&vhdx)?;
        Ok(vhdx)
    }

    /// Makes an image that holds the disk in the file `raw`, and writes it down in the ledger. It is
    /// not attached yet. That disk must not be attached at the same time, because both have the same
    /// ids.
    pub fn create_copy(&self, name: &str, raw: &Path) -> Result<Vhdx<'_>, String> {
        let path = self.directory.join(file_name(name)?);
        let path = path.with_extension(image::FIXED);
        let vhdx = self.vhdx(Image::fixed(&self.directory, path)?);
        explain("the copy of a disk", fixed::write(vhdx.path(), raw))?;
        self.record(&vhdx)?;
        Ok(vhdx)
    }

    /// An empty folder, for the volume of [`Self::create_large`]. It stays after the test, but no
    /// longer leads to a volume then.
    pub fn folder_for_volume(&self) -> Result<PathBuf, String> {
        let folder = self.directory.join(FOLDER);
        // Removes a mount point, and never what is on a volume.
        match fs::remove_dir(&folder) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(format!("{}: {error}", folder.display()));
            }
            _ => {}
        }
        explain("the folder for a volume", fs::create_dir(&folder))?;
        Ok(folder)
    }

    /// Makes an image on the volume of `outer`, which is mounted to [`Self::folder_for_volume`],
    /// and writes it down in the ledger. It must be dropped before `outer`.
    pub fn create_inside<'a>(&'a self, name: &str, outer: &'a Vhdx) -> Result<Vhdx<'a>, String> {
        let folder = self.directory.join(FOLDER);
        let inner = self.vhdx(self.image_at(folder.join(file_name(name)?))?);
        self.expect_volume_of(outer, &folder)?;
        self.machine.run(Request::Create(&inner.image))?;
        self.record(&inner)?;
        Ok(inner)
    }

    fn expect_volume_of(&self, outer: &Vhdx, folder: &Path) -> Result<(), String> {
        let volume = self.machine.volume_at(folder)?;
        let volume = volume.ok_or("no volume is mounted for the image")?;
        let disks = self.machine.disks_with(&volume)?;
        if disks == [outer.disk_number()?] {
            Ok(())
        } else {
            Err(format!("{volume:?} is on {disks:?}"))
        }
    }

    /// Knows an image on another one by its folder, and a copy of a disk by its extension.
    pub(super) fn image_at(&self, path: PathBuf) -> Result<Image, String> {
        let folder = self.directory.join(FOLDER);
        if path.parent() == Some(&folder) {
            Image::nested(&folder, path)
        } else if path.extension().is_some_and(|it| it == image::FIXED) {
            Image::fixed(&self.directory, path)
        } else {
            Image::new(&self.directory, path)
        }
    }
}
