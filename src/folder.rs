//! The folder that Claude gets to see, and the folders it must never see.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::names::Names;
use crate::walk::show;
use crate::{About, Result, sha256, stop};

pub struct Project {
    pub path: PathBuf,
    /// Where the folder is inside the box
    pub inside: PathBuf,
    pub config: PathBuf,
    pub data: PathBuf,
    /// The storage with Claude's chat history for this project
    pub volume: String,
}

const PERSONAL: [&str; 6] = ["Desktop", "Documents", "Downloads", "Music", "Pictures", "Videos"];
const SYSTEM: [&str; 16] = [
    "/bin", "/boot", "/dev", "/etc", "/lib", "/lib32", "/lib64", "/proc", "/root", "/run", "/sbin", "/sys", "/usr",
    "/var/lib", "/var/log", "/var/run",
];
const SHARED: [&str; 8] = ["/", "/home", "/media", "/mnt", "/opt", "/srv", "/tmp", "/var"];

/// One word for programs, and a sentence for you.
pub type Problem = (&'static str, &'static str);

/// Why this folder can't be used, if so. `homes` are all folders that count as your home.
fn problem(dir: &Path, homes: &[PathBuf]) -> Option<Problem> {
    for home in homes {
        if home.starts_with(dir) {
            return Some((
                "home",
                "This folder holds your whole home folder. Go to one project's folder first: cd <folder>",
            ));
        }
        if let Ok(below) = dir.strip_prefix(home) {
            if below.as_os_str().as_bytes().starts_with(b".") {
                return Some((
                    "hidden",
                    "This is a hidden folder in your home, which can hold keys and settings. Use a project's folder.",
                ));
            }
            if PERSONAL.iter().any(|name| below == Path::new(name)) {
                return Some((
                    "personal",
                    "This folder holds personal files. Make a folder for the project first: mkdir <name>",
                ));
            }
        }
    }
    if SYSTEM.iter().any(|system| dir.starts_with(system)) || dir.starts_with("/var/spool") {
        return Some(("system", "This folder belongs to the system. Go to a project's folder first."));
    }
    // Directly in /home is somebody's home folder, and directly in /media a whole drive
    let whole = dir.parent().is_some_and(|parent| parent == Path::new("/home") || parent == Path::new("/media"));
    if whole || SHARED.iter().any(|shared| dir == Path::new(shared)) {
        return Some(("shared", "This folder holds much more than one project. Go to the project's own folder first."));
    }
    if !can_mount(dir) {
        return Some((
            "letters",
            "This folder's path has a comma, quote, backslash or line break in it, which ai-box can't handle safely.",
        ));
    }
    None
}

/// Podman and Docker read these letters in a path as something else.
pub fn can_mount(path: &Path) -> bool {
    !path.as_os_str().as_bytes().iter().any(|b| matches!(b, b',' | b'"' | b'\\') || b.is_ascii_control())
        && path.to_str().is_some()
}

pub fn check_mount(path: &Path) -> Result<()> {
    if can_mount(path) {
        return Ok(());
    }
    stop(format!(
        "This path has a comma, quote, backslash or line break in it, so it can't be protected: {}",
        show(path)
    ))
}

/// The home folder that the system has for this user, whatever HOME says.
fn system_home(user: u32) -> Option<PathBuf> {
    let found = Command::new("getent").args(["passwd", &user.to_string()]).output().ok()?;
    let line = String::from_utf8(found.stdout).ok()?;
    line.trim_end().split(':').nth(5).filter(|home| home.starts_with('/')).map(PathBuf::from)
}

fn short_name(dir: &Path) -> String {
    let name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect()
}

impl Project {
    /// The current folder, if it is safe to show to Claude.
    pub fn here(names: &Names) -> Result<Project> {
        match Project::look(names)? {
            (_, Some((_, problem))) => stop(problem),
            (project, None) => Ok(project),
        }
    }

    /// The same, but it is up to the caller to refuse an unsafe folder.
    pub fn look(names: &Names) -> Result<(Project, Option<Problem>)> {
        let path = std::env::current_dir().about("Can't open this folder")?.canonicalize()?;
        let homes: Vec<PathBuf> = [Some(names.home.clone()), system_home(names.user)]
            .into_iter()
            .flatten()
            .map(|home| home.canonicalize().unwrap_or(home))
            .collect();
        let problem = problem(&path, &homes);
        let id = &sha256::hex(path.as_os_str().as_bytes())[..16];
        Ok((Project::named(names, id, &short_name(&path), path), problem))
    }

    /// An empty folder, so that there is nothing to see while you sign in.
    pub fn for_sign_in(names: &Names) -> Result<Project> {
        let path = names.data.join("sign-in");
        std::fs::create_dir_all(&path).about(show(&path))?;
        Ok(Project::named(names, "sign-in", "sign-in", path.canonicalize()?))
    }

    fn named(names: &Names, id: &str, short: &str, path: PathBuf) -> Project {
        Project {
            path,
            inside: Path::new("/work").join(short),
            config: names.config.join("projects").join(id),
            data: names.data.join("projects").join(id),
            volume: format!("{}-{id}", names.prefix),
        }
    }

    /// Where a file of the project is inside the box.
    pub fn inside(&self, path: &Path) -> PathBuf {
        path.strip_prefix(&self.path).map(|below| self.inside.join(below)).unwrap_or(path.to_path_buf())
    }

    pub fn below<'a>(&self, path: &'a Path) -> &'a Path {
        path.strip_prefix(&self.path).unwrap_or(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_folders_have_a_problem() {
        let homes = [PathBuf::from("/home/me"), PathBuf::from("/data/me")];
        for dir in [
            "/",
            "/home",
            "/home/me",
            "/home/other",
            "/data",
            "/data/me",
            "/home/me/.ssh",
            "/home/me/.config/a/b",
            "/home/me/Documents",
            "/data/me/Downloads",
            "/etc",
            "/etc/x",
            "/usr/share/x",
            "/lib64/x",
            "/root/x",
            "/run/user/1",
            "/var",
            "/var/lib/x",
            "/var/log",
            "/var/spool/x",
            "/media/disk",
            "/mnt",
            "/opt",
            "/srv",
            "/tmp",
            "/proc/1",
            "/sys",
            "/dev/shm",
            "/boot",
            "/home/me/a,b",
            "/home/me/a\"b",
            "/home/me/a\\b",
            "/home/me/a\nb",
        ] {
            assert!(problem(Path::new(dir), &homes).is_some(), "{dir}");
        }
    }

    #[test]
    fn project_folders_have_none() {
        let homes = [PathBuf::from("/home/me")];
        for dir in [
            "/home/me/app",
            "/home/me/Documents/app",
            "/home/me/a b/c",
            "/home/me/x/.hidden",
            "/home/meg/app",
            "/srv/app",
            "/opt/app",
            "/mnt/disk/app",
            "/media/disk/app",
            "/tmp/app",
            "/var/www/app",
            "/library/app",
            "/home/me/ünï",
        ] {
            assert_eq!(problem(Path::new(dir), &homes), None, "{dir}");
        }
    }

    #[test]
    fn short_names_are_plain() {
        assert_eq!(short_name(Path::new("/a/my app:1")), "my_app_1");
        assert_eq!(short_name(Path::new("/a/ok-1.2_x")), "ok-1.2_x");
    }
}
