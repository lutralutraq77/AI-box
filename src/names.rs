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
        // The tests set AI_BOX_TEST, so that they never touch your own boxes
        let test = if std::env::var_os("AI_BOX_TEST").is_some() { "test-" } else { "" };
        Ok(Names {
            config: home.join(".config/ai-box"),
            data: home.join(".local/share/ai-box"),
            home,
            prefix: format!("ai-box-{test}{user}"),
            image: format!("localhost/ai-box:{test}u{user}"),
            user,
        })
    }

    pub fn token(&self) -> PathBuf {
        self.config.join("token")
    }
}
