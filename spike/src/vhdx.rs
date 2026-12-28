//! Disk images of 64 MiB. A disk is chosen only by the path of the image that was just made,
//! never by a number or a letter.

use std::fs;
use std::path::{Path, PathBuf};

use crate::programs::diskpart;
use crate::report::{Facts, outcome, say};
use crate::win;

pub struct Vhdx {
    pub image: PathBuf,
    /// The folder that its volume is mounted to.
    pub mount: PathBuf,
}

impl Vhdx {
    fn new(directory: &Path, name: &str) -> Result<Self, String> {
        let mount = directory.join(format!("{name}-mount"));
        say("mount folder", fs::create_dir(&mount))?;
        let image = directory.join(format!("{name}.vhdx"));
        if image.exists() {
            return Err(format!("{} exists already", image.display()));
        }
        Ok(Self { image, mount })
    }

    /// Runs a script. Its file lies beside the image.
    fn run(&self, script: &[String]) -> Result<(), String> {
        let output = diskpart(&self.image.with_extension("txt"), script)?;
        println!("diskpart: {}", output.replace('\n', " / "));
        Ok(())
    }

    /// Makes sure that the folder leads to another volume, and not to that of the runner.
    fn check_mount(&self) -> Result<(), String> {
        let outside = say("identity", win::identity(&place_of(&self.image)))?;
        let inside = say("identity of the volume", win::identity(&self.mount))?;
        if inside.volume == outside.volume {
            return Err("the volume is not mounted".to_owned());
        }
        Ok(())
    }

    pub fn detach(&self) -> Result<(), String> {
        self.run(&detach_script(&self.image))
    }
}

fn place_of(image: &Path) -> PathBuf {
    image.parent().map(Path::to_owned).unwrap_or_default()
}

/// Makes a formatted volume. First with one script per step, as the test harness needs it, and
/// if that fails with a single script, so that the other questions still get their volume.
pub fn volume(directory: &Path, facts: &mut Facts) -> Result<Vhdx, String> {
    let vhdx = Vhdx::new(directory, "steps")?;
    let mut steps = || {
        for (step, script) in [
            ("create", vec![create_command(&vhdx.image)]),
            ("attach", attach_script(&vhdx.image)),
            ("format_mount", format_script(&vhdx.image, &vhdx.mount)),
        ] {
            let result = vhdx.run(&script);
            facts.note(&format!("vhdx_{step}"), outcome(&result));
            result?;
        }
        let mounted = vhdx.check_mount();
        facts.note("vhdx_mounted", outcome(&mounted));
        mounted
    };
    if steps().is_ok() {
        return Ok(vhdx);
    }
    let vhdx = Vhdx::new(directory, "single")?;
    let result = vhdx.run(&single_script(&vhdx.image, &vhdx.mount));
    let result = result.and_then(|()| vhdx.check_mount());
    facts.note("vhdx_single_script", outcome(&result));
    result.map(|()| vhdx)
}

/// Detaches and deletes the images in a directory, and returns what did not work.
pub fn remove_all(directory: &Path) -> Vec<String> {
    let entries = fs::read_dir(directory).into_iter().flatten().flatten();
    let images = entries.map(|entry| entry.path());
    let images = images.filter(|path| path.extension().is_some_and(|it| it == "vhdx"));
    let mut problems = Vec::new();
    for image in images {
        // Fails if it is not attached. If it is, it cannot be deleted.
        let detached = diskpart(&image.with_extension("txt"), &detach_script(&image));
        if let Err(error) = say("deleting the image", fs::remove_file(&image)) {
            problems.push(format!("{error}, detach: {}", outcome(&detached)));
        }
    }
    problems
}

fn select_command(image: &Path) -> String {
    format!("select vdisk file=\"{}\"", image.display())
}

fn create_command(image: &Path) -> String {
    let image = image.display();
    format!("create vdisk file=\"{image}\" maximum=64 type=expandable")
}

fn attach_script(image: &Path) -> Vec<String> {
    vec![select_command(image), "attach vdisk".to_owned()]
}

fn detach_script(image: &Path) -> Vec<String> {
    vec![select_command(image), "detach vdisk".to_owned()]
}

/// Without a selected disk, each command after the first one is an error and changes nothing.
fn format_script(image: &Path, mount: &Path) -> Vec<String> {
    vec![
        select_command(image),
        // The policy for new disks may leave it offline or read-only.
        "online disk noerr".to_owned(),
        "attributes disk clear readonly noerr".to_owned(),
        "create partition primary".to_owned(),
        "format fs=ntfs quick label=SPIKE".to_owned(),
        format!("assign mount=\"{}\"", mount.display()),
    ]
}

fn single_script(image: &Path, mount: &Path) -> Vec<String> {
    let mut script = vec![create_command(image)];
    script.extend(attach_script(image));
    script.extend(format_script(image, mount));
    script
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_is_selected_only_by_the_path_of_its_image() {
        let (image, mount) = (Path::new("C:\\s\\a.vhdx"), Path::new("C:\\s\\m"));
        let scripts = [
            attach_script(image),
            detach_script(image),
            format_script(image, mount),
            single_script(image, mount),
        ];
        for script in scripts {
            let mut lines = script.iter().filter(|it| !it.starts_with("create vdisk "));
            assert_eq!(lines.next().unwrap(), "select vdisk file=\"C:\\s\\a.vhdx\"");
            let all = script.join("\n");
            let words = ["select disk", "select volume", "letter", "clean"];
            assert!(!words.iter().any(|word| all.contains(word)), "{all}");
        }
    }
}
