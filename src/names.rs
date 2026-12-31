//! Where things are kept, and what they are called.

use std::path::{Path, PathBuf};

use crate::{Result, folder, stop, sys};

pub struct Names {
    pub home: PathBuf,
    /// The sign-in and the lists of allowed sites
    pub config: PathBuf,
    /// The program, logs and what a running session needs
    pub data: PathBuf,
    /// The start of every container's and volume's name
    pub prefix: String,
    pub image: String,
    pub user: u32,
    /// The part of the disk that is only for AI Box: the projects, and Claude's home for each
    pub space: PathBuf,
    /// The file that holds that part
    pub disk: PathBuf,
    /// Linux's name for the group of all boxes, which share one limit
    pub slice: String,
}

impl Names {
    pub fn new() -> Result<Names> {
        let home = match std::env::var_os("HOME") {
            Some(home) if !home.is_empty() => PathBuf::from(home),
            _ => return stop("HOME isn't set, so it isn't clear where your home folder is."),
        };
        let user = sys::user();
        // The tests set AI_BOX_TEST, so that they never touch your own boxes
        let test = if std::env::var_os("AI_BOX_TEST").is_some() { "test-" } else { "" };
        let name = format!("{test}{}", folder::account(user).unwrap_or(user.to_string()));
        let plain = test.trim_end_matches('-');
        Ok(Names {
            space: Path::new("/srv/ai-box").join(&name),
            disk: Path::new("/var/lib/ai-box").join(format!("{name}.img")),
            // A - would put it inside another group
            slice: format!("aibox{plain}{user}.slice"),
            config: home.join(".config/ai-box"),
            data: home.join(".local/share/ai-box"),
            home,
            prefix: format!("ai-box-{test}{user}"),
            image: format!("localhost/ai-box:{test}u{user}"),
            user,
        })
    }

    /// Where the projects are.
    pub fn projects(&self) -> PathBuf {
        self.space.join("projects")
    }

    pub fn token(&self) -> PathBuf {
        self.config.join("token")
    }
}
