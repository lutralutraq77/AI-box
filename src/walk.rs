//! Everything in a project's folder, without following links.

use std::ffi::OsStr;
use std::fs::{self, FileType};
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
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

/// A folder of yours that is closed to reading stops the walk: Claude has your user number, so it
/// could open that folder, and nobody would have looked for secrets in it.
/// Somebody else's closed folder is left out, because Claude can't open it either.
pub fn walk(top: &Path) -> Result<Vec<Entry>> {
    let mut found = Vec::new();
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
            found.push(Entry { path: entry.path(), kind });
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
    fn printed_names_cannot_steer_the_terminal() {
        assert_eq!(show(Path::new("/a b/\u{1b}[2J\n")), "/a b/\\u{1b}[2J\\n");
    }
}
