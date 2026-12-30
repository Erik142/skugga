//! The proof that this is a hosted runner, and the names of all that the probe makes.

use std::path::{Path, PathBuf};

/// A runner of GitHub, which is deleted after the run. Nothing starts without one.
#[derive(Debug)]
pub struct Runner {
    /// Belongs to this run alone, so a folder with it in its name is one of this run.
    run: String,
    pub system32: PathBuf,
    /// For scripts and logs.
    pub temp: PathBuf,
}

impl Runner {
    /// Refuses every other computer. `variable` reads an environment variable.
    pub fn new(variable: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let is = |name, value| variable(name).as_deref() == Some(value);
        if !is("GITHUB_ACTIONS", "true") || !is("RUNNER_ENVIRONMENT", "github-hosted") {
            return Err("this runs only on a GitHub-hosted runner".to_owned());
        }
        let number = |name| {
            variable(name)
                .filter(|it| !it.is_empty() && it.bytes().all(|byte| byte.is_ascii_digit()))
                .ok_or(format!("{name} is no number"))
        };
        let directory = |name| {
            let value = variable(name).ok_or(format!("{name} is not set"))?;
            Ok::<_, String>(PathBuf::from(value))
        };
        Ok(Self {
            run: format!(
                "{}-{}",
                number("GITHUB_RUN_ID")?,
                number("GITHUB_RUN_ATTEMPT")?
            ),
            system32: directory("SystemRoot")?.join("System32"),
            temp: directory("RUNNER_TEMP")?,
        })
    }

    pub fn images(&self, program_data: &Path) -> PathBuf {
        program_data.join(format!("skugga-probe-images-{}", self.run))
    }

    pub fn rights(&self, program_data: &Path) -> PathBuf {
        program_data.join(format!("skugga-probe-rights-{}", self.run))
    }
}

/// A disk image that lies directly in the folder of the probe. Its path cannot end the quotes or
/// the line of a script.
#[derive(Debug)]
pub struct Image(PathBuf);

impl Image {
    /// The blank disk, and the parent of the other one.
    pub fn base(directory: &Path) -> Result<Self, String> {
        Self::new(directory, "base.vhdx")
    }

    pub fn child(directory: &Path) -> Result<Self, String> {
        Self::new(directory, "child.vhdx")
    }

    fn new(directory: &Path, name: &str) -> Result<Self, String> {
        let path = directory.join(name);
        let is_safe = |path: &str| {
            path.chars()
                .all(|it| (' '..='~').contains(&it) && it != '"')
        };
        if path.to_str().is_some_and(is_safe) {
            Ok(Self(path))
        } else {
            Err(format!("{} cannot be used in a script", path.display()))
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const HOSTED: [(&str, &str); 6] = [
        ("GITHUB_ACTIONS", "true"),
        ("RUNNER_ENVIRONMENT", "github-hosted"),
        ("GITHUB_RUN_ID", "12"),
        ("GITHUB_RUN_ATTEMPT", "1"),
        ("SystemRoot", "C:\\Windows"),
        ("RUNNER_TEMP", "D:\\a\\_temp"),
    ];

    /// `changed` replaces one variable, or removes it.
    fn runner(changed: Option<(&str, Option<&str>)>) -> Result<Runner, String> {
        Runner::new(|name| match changed {
            Some((other, value)) if other == name => value.map(str::to_owned),
            _ => {
                let found = HOSTED.iter().find(|(it, _)| *it == name);
                found.map(|(_, value)| (*value).to_owned())
            }
        })
    }

    #[test]
    fn refuses_all_but_a_hosted_runner() {
        assert!(runner(None).is_ok());
        for (name, value) in [
            ("GITHUB_ACTIONS", None),
            ("GITHUB_ACTIONS", Some("false")),
            ("RUNNER_ENVIRONMENT", None),
            ("RUNNER_ENVIRONMENT", Some("self-hosted")),
            ("GITHUB_RUN_ID", None),
            ("GITHUB_RUN_ID", Some("..\\x")),
            ("GITHUB_RUN_ATTEMPT", Some("")),
            ("SystemRoot", None),
            ("RUNNER_TEMP", None),
        ] {
            let refused = runner(Some((name, value))).is_err();
            assert!(refused, "{name}={value:?}");
        }
    }

    #[test]
    fn folders_carry_the_number_of_the_run() {
        let runner = runner(None).unwrap();
        let place = Path::new("data");
        assert_eq!(runner.images(place), place.join("skugga-probe-images-12-1"));
        assert_eq!(runner.rights(place), place.join("skugga-probe-rights-12-1"));
    }

    #[test]
    fn a_path_that_ends_quotes_or_lines_is_no_image() {
        assert!(Image::base(Path::new("C:\\data")).is_ok());
        for bad in ["C:\\a\"b", "C:\\a\nb", "C:\\a\u{e5}"] {
            assert!(Image::base(Path::new(bad)).is_err(), "{bad:?}");
        }
    }
}
