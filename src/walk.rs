//! Everything in a project's folder, without following links.

use std::ffi::OsStr;
use std::fs::{self, FileType};
use std::io::{ErrorKind, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::{About, Result, stop, sys};

pub struct Entry {
    pub path: PathBuf,
    pub kind: FileType,
}

impl Entry {
    pub fn name(&self) -> &[u8] {
        self.path.file_name().unwrap_or(OsStr::new("")).as_bytes()
    }
}

/// Claude makes these files, so nothing here may take whatever size they have. For all names together, in
/// bytes. A project with a million files is far below it.
const MOST_NAMES: usize = 512 << 20;
/// More than any file that is read whole needs.
pub const MOST_IN_A_FILE: u64 = 1 << 20;

/// Opening a pipe would wait forever otherwise
const DONT_WAIT: i32 = 0o4000;

/// What is in a file, or nothing if it is too large, or no normal file, and so not what it should be.
pub fn read_small(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let mut content = Vec::new();
    let file = fs::File::options().read(true).custom_flags(DONT_WAIT).open(path)?;
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    file.take(MOST_IN_A_FILE + 1).read_to_end(&mut content)?;
    Ok((content.len() as u64 <= MOST_IN_A_FILE).then_some(content))
}

/// A folder of yours that is closed to reading stops the walk: Claude has your user number, so it
/// could open that folder, and nobody would have looked for secrets in it.
/// Somebody else's closed folder is left out, because Claude can't open it either.
pub fn walk(top: &Path) -> Result<Vec<Entry>> {
    walk_up_to(top, MOST_NAMES)
}

fn walk_up_to(top: &Path, most: usize) -> Result<Vec<Entry>> {
    let mut found = Vec::new();
    let mut names = 0;
    let mut folders = vec![top.to_path_buf()];
    while let Some(folder) = folders.pop() {
        if !sys::can_open_folder(&folder) {
            match fs::symlink_metadata(&folder) {
                Ok(data) if data.uid() == sys::user() => {
                    return stop(format!(
                        "Can't look for secrets in {}, because it is closed to reading. Claude was not started.",
                        show(&folder)
                    ));
                }
                _ => continue,
            }
        }
        let entries = match fs::read_dir(&folder) {
            // It was deleted a moment ago
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            entries => entries.about(show(&folder))?,
        };
        for entry in entries {
            let entry = entry.about(show(&folder))?;
            let kind = match entry.file_type() {
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                kind => kind.about(show(&entry.path()))?,
            };
            if kind.is_dir() {
                folders.push(entry.path());
            }
            let path = entry.path();
            names += path.as_os_str().len();
            if names > most {
                return stop("There are too many files in this folder to look for secrets. Claude was not started.");
            }
            found.push(Entry { path, kind });
        }
    }
    Ok(found)
}

/// A path that is safe to print: Claude can choose file names, and some letters steer a terminal.
pub fn show(path: &Path) -> String {
    path.to_string_lossy().escape_debug().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestProject;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_pipe_instead_of_a_file_does_not_make_it_wait() {
        let test = TestProject::new();
        let pipe = test.path("config");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        assert_eq!(read_small(&pipe).unwrap(), None);
        assert!(read_small(&test.path("never")).is_err());
    }

    #[test]
    fn finds_everything_but_follows_no_link() {
        let test = TestProject::new();
        test.write("a/b/c", "x");
        test.write("d", "x");
        symlink(&test.0.data, test.path("link")).unwrap();
        fs::write(test.0.data.join("outside"), "x").unwrap();
        let mut found: Vec<_> = walk(&test.0.path).unwrap().into_iter().map(|entry| entry.path).collect();
        found.sort();
        assert_eq!(found, ["a", "a/b", "a/b/c", "d", "link"].map(|name| test.path(name)));
        assert!(walk(&test.path("deleted")).unwrap().is_empty());
    }

    #[test]
    fn too_many_files_stop_the_walk() {
        let test = TestProject::new();
        test.write("abc", "");
        let length = test.path("abc").as_os_str().len();
        assert_eq!(walk_up_to(&test.0.path, length).unwrap().len(), 1);
        assert!(walk_up_to(&test.0.path, length - 1).is_err());
    }

    #[test]
    fn huge_files_are_not_read() {
        let test = TestProject::new();
        test.write("fits", &"x".repeat(MOST_IN_A_FILE as usize));
        assert_eq!(read_small(&test.path("fits")).unwrap().unwrap().len() as u64, MOST_IN_A_FILE);
        // Takes no space, but would be endless in memory
        fs::File::create(test.path("huge")).unwrap().set_len(1 << 40).unwrap();
        assert!(read_small(&test.path("huge")).unwrap().is_none());
        assert!(read_small(&test.path("missing")).is_err());
    }

    #[test]
    fn printed_names_cannot_steer_the_terminal() {
        assert_eq!(show(Path::new("/a b/\u{1b}[2J\n")), "/a b/\\u{1b}[2J\\n");
    }
}
