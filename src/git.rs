//! git's settings and hooks can start programs with your rights when you use git outside the box.
//! So Claude can't change the ones that are there, and you get a warning about new ones.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::folder::Project;
use crate::walk::{Entry, read_small, show, walk};
use crate::{About, Result, say, sha256, stop};

/// The files in a git folder that decide which programs git starts.
pub const SETTINGS: [&str; 4] = ["config", "config.worktree", "commondir", "gitdir"];

/// Every folder that git would accept as a repository, whatever its name.
pub fn folders(entries: &[Entry]) -> BTreeSet<PathBuf> {
    entries
        .iter()
        .filter(|entry| entry.name() == b"HEAD")
        .filter_map(|entry| entry.path.parent())
        .filter(|dir| dir.join("commondir").exists() || (dir.join("objects").is_dir() && dir.join("refs").is_dir()))
        .map(Path::to_path_buf)
        .collect()
}

/// In a submodule or worktree, `.git` is a file that says where the git folder is. It can also be a link.
pub fn pointers(entries: &[Entry]) -> impl Iterator<Item = &Entry> {
    entries.iter().filter(|entry| entry.name() == b".git" && !entry.kind.is_dir())
}

/// What matters about each file: where it leads if it is a link, and what is in it.
pub type Fingerprint = BTreeMap<String, String>;

fn look(path: &Path) -> String {
    let link = fs::read_link(path).map(|to| to.as_os_str().as_bytes().escape_ascii().to_string()).unwrap_or_default();
    let is_file = fs::metadata(path).is_ok_and(|data| data.is_file());
    let content = match is_file.then(|| read_small(path)) {
        Some(Ok(Some(content))) => sha256::hex(&content),
        // Nobody can choose the time of the last change, and nobody can change a file without it
        Some(Ok(None)) => fs::metadata(path).map_or("unreadable".to_string(), |data| {
            format!("{} {} {}.{}", data.ino(), data.len(), data.ctime(), data.ctime_nsec())
        }),
        Some(Err(_)) => "unreadable".to_string(),
        None => String::new(),
    };
    format!("{link}\t{content}")
}

pub fn fingerprint(project: &Project, entries: &[Entry]) -> Fingerprint {
    let mut files: BTreeSet<PathBuf> = pointers(entries).map(|entry| entry.path.clone()).collect();
    for dir in folders(entries) {
        files.extend(SETTINGS.iter().map(|name| dir.join(name)));
        let hooks = dir.join("hooks");
        // Through a link too, which the list of entries doesn't follow
        files.extend(fs::read_dir(&hooks).into_iter().flatten().flatten().map(|entry| entry.path()));
        files.insert(hooks);
    }
    files
        .iter()
        .filter(|file| fs::symlink_metadata(file).is_ok())
        // Every byte that isn't plain text is written as a number, so that no two names look the same
        .map(|file| (project.below(file).as_os_str().as_bytes().escape_ascii().to_string(), look(file)))
        .collect()
}

fn changed(before: &Fingerprint, after: &Fingerprint) -> Vec<String> {
    let names: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    names.into_iter().filter(|name| before.get(*name) != after.get(*name)).cloned().collect()
}

fn saved(project: &Project) -> PathBuf {
    project.data.join("git-before")
}

/// Kept in a file, so that a session that is cut off gets its warning at the next start.
pub fn remember(project: &Project, entries: &[Entry]) -> Result<()> {
    let lines: String = fingerprint(project, entries).iter().map(|(name, what)| format!("{name}\t{what}\n")).collect();
    fs::write(saved(project), lines).about("Can't store what git's settings are")
}

/// What is different since `remember`.
fn changes(project: &Project) -> Vec<String> {
    let Ok(text) = fs::read_to_string(saved(project)) else { return Vec::new() };
    let before = text
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(name, what)| (name.to_string(), what.to_string()))
        .collect();
    match walk(&project.path) {
        Ok(entries) => changed(&before, &fingerprint(project, &entries)),
        Err(_) => {
            vec![
                "(a folder in this project is closed to reading now, or there are too many files, so git's settings \
                 can't be checked)"
                    .into(),
            ]
        }
    }
}

pub fn report(project: &Project) {
    let names = changes(project);
    if !names.is_empty() {
        say("WARNING: git settings or hooks appeared or changed while Claude was running. They can start programs");
        say("when you use git here, outside the box. If it wasn't you, look at these first:");
        names.iter().for_each(|name| eprintln!("  {name}"));
        let mut all = unseen(project);
        all.extend(names);
        let lines: String = all.iter().map(|name| format!("{name}\n")).collect();
        let _ = fs::write(unseen_file(project), lines);
    }
}

fn unseen_file(project: &Project) -> PathBuf {
    project.data.join("git-changed")
}

/// What `report` named and nobody has said to have looked at. For a page, which shows it later.
pub fn unseen(project: &Project) -> BTreeSet<String> {
    fs::read_to_string(unseen_file(project)).unwrap_or_default().lines().map(str::to_string).collect()
}

pub fn seen(project: &Project) {
    let _ = fs::remove_file(unseen_file(project));
}

pub fn forget_saved(project: &Project) {
    let _ = fs::remove_file(saved(project));
}

/// Whether a line of git's settings holds a password or token.
fn holds_password(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    if line.contains("extraheader") {
        return true;
    }
    line.split("://").skip(1).any(|address| {
        let host = address.split(['/', ' ', '\t', '"']).next().unwrap_or_default();
        let Some((who, _)) = host.rsplit_once('@') else { return false };
        match who.split_once(':') {
            Some((_, password)) => !password.is_empty(),
            // A token can also stand in the place of the name
            None => {
                who.len() >= 20 || who.starts_with("glpat-") || (who.starts_with("gh") && who.get(3..4) == Some("_"))
            }
        }
    })
}

/// Stops if git's settings hold a password or token, because Claude could read it.
pub fn check_passwords(entries: &[Entry]) -> Result<()> {
    for dir in folders(entries) {
        for file in ["config", "config.worktree"].map(|name| dir.join(name)) {
            let Ok(text) = read_small(&file) else { continue };
            let Some(text) = text else {
                return stop(format!("{} is far too large for git's settings. Look at it first.", show(&file)));
            };
            if String::from_utf8_lossy(&text).lines().any(holds_password) {
                return stop(format!(
                    "There is a password or token in {}, and Claude could read it. Take it out first. \
                     For one in the project's address: git remote set-url origin <address without it>",
                    show(&file)
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestProject;
    use std::os::unix::fs::symlink;

    #[test]
    fn passwords_in_settings() {
        for line in [
            "url = https://me:pass@example.com/x",
            "url = https://:pass@example.com/x",
            "url = https://ghp_0123@github.com/x",
            "url = https://GHO_0123@github.com/x",
            "url = https://glpat-1@example.com/x",
            "url = https://aaaaaaaaaaaaaaaaaaaa@example.com",
            "[url \"https://me:pass@example.com/\"]",
            "extraHeader = AUTHORIZATION: basic x",
            "url = https://a@b@me:p@ss@example.com",
        ] {
            assert!(holds_password(line), "{line}");
        }
        for line in [
            "url = https://github.com/me/x",
            "url = https://me@example.com/x",
            "url = https://ghost@example.com/x",
            "url = https://example.com:8080/x",
            "url = https://example.com/a:b@c",
            "url = git@github.com:me/x.git",
            "url = ssh://git@example.com/x",
        ] {
            assert!(!holds_password(line), "{line}");
        }
    }

    #[test]
    fn changes_are_named_once() {
        let print = |items: &[(&str, &str)]| -> Fingerprint {
            items.iter().map(|(name, what)| (name.to_string(), what.to_string())).collect()
        };
        let before = print(&[("same", "1"), ("gone", "1"), ("other", "1")]);
        let after = print(&[("same", "1"), ("new", "1"), ("other", "2")]);
        assert_eq!(changed(&before, &after), ["gone", "new", "other"]);
        assert!(changed(&before, &before).is_empty());
    }

    fn found(test: &TestProject) -> Vec<Entry> {
        walk(&test.0.path).unwrap()
    }

    #[test]
    fn what_counts_as_a_git_folder() {
        let test = TestProject::new();
        for name in ["whole/HEAD", "worktree/HEAD", "worktree/commondir", "no-refs/HEAD", "no-objects/HEAD", "none/x"] {
            test.write(name, "x");
        }
        for name in ["whole/objects/", "whole/refs/", "no-refs/objects/", "no-objects/refs/"] {
            test.write(name, "");
        }
        let expected = BTreeSet::from([test.path("whole"), test.path("worktree")]);
        assert_eq!(folders(&found(&test)), expected);

        test.write("module/.git", "gitdir: x");
        test.write("normal/.git/", "");
        test.write("other/file", "");
        let pointers: Vec<PathBuf> = pointers(&found(&test)).map(|entry| entry.path.clone()).collect();
        assert_eq!(pointers, [test.path("module/.git")]);
    }

    #[test]
    fn every_change_to_settings_is_noticed() {
        let test = TestProject::new();
        let project = &test.0;
        for name in [".git/objects/", ".git/refs/", ".git/hooks/"] {
            test.write(name, "");
        }
        test.write(".git/HEAD", "x");
        test.write(".git/config", "one");
        test.write("elsewhere", "same");
        assert!(changes(project).is_empty(), "nothing was remembered yet");
        remember(project, &found(&test)).unwrap();
        assert!(changes(project).is_empty());

        test.write("normal-work", "x");
        test.write(".git/objects/new", "x");
        assert!(changes(project).is_empty());

        test.write(".git/config", "two");
        assert_eq!(changes(project), [".git/config"]);
        test.write(".git/hooks/post-merge", "x");
        test.write("lib/.git", "gitdir: x");
        assert_eq!(changes(project), [".git/config", ".git/hooks/post-merge", "lib/.git"]);

        // The same text, but now Claude can change it in another place
        test.write(".git/config", "same");
        remember(project, &found(&test)).unwrap();
        fs::remove_file(test.path(".git/config")).unwrap();
        symlink("../elsewhere", test.path(".git/config")).unwrap();
        assert_eq!(changes(project), [".git/config"]);

        assert!(unseen(project).is_empty());
        report(project);
        forget_saved(project);
        assert!(changes(project).is_empty());
        report(project);
        assert_eq!(unseen(project), BTreeSet::from([".git/config".to_string()]));
        seen(project);
        assert!(unseen(project).is_empty());
    }

    #[test]
    fn a_password_stops_the_start() {
        let test = TestProject::new();
        test.write("repo/HEAD", "x");
        test.write("repo/objects/", "");
        test.write("repo/refs/", "");
        test.write("repo/config", "url = https://example.com/x");
        assert!(check_passwords(&found(&test)).is_ok());
        test.write("repo/config.worktree", "url = https://me:pass@example.com/x");
        let stop = check_passwords(&found(&test)).unwrap_err();
        assert!(stop.text.contains("repo/config.worktree"), "{}", stop.text);
    }
}
