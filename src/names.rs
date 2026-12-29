//! Where things are kept, and what they are called.

use std::path::PathBuf;

use crate::{Result, stop, sys};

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
}

impl Names {
    pub fn new() -> Result<Names> {
        let home = match std::env::var_os("HOME") {
            Some(home) if !home.is_empty() => PathBuf::from(home),
            _ => return stop("HOME isn't set, so it isn't clear where your home folder is."),
        };
        let user = sys::user();
        // The tests set CLAUDE_BOX_TEST, so that they never touch your own boxes
        let test = if std::env::var_os("CLAUDE_BOX_TEST").is_some() { "test-" } else { "" };
        Ok(Names {
            config: home.join(".config/claude-box"),
            data: home.join(".local/share/claude-box"),
            home,
            prefix: format!("claude-box-{test}{user}"),
            image: format!("localhost/claude-box:{test}u{user}"),
            user,
        })
    }

    pub fn token(&self) -> PathBuf {
        self.config.join("token")
    }
}
