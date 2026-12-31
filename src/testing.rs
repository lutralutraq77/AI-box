//! A project in a folder of its own, for the tests.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::folder::Project;

pub struct TestProject(pub Project, PathBuf);

impl TestProject {
    pub fn new() -> TestProject {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let top = std::env::temp_dir().join(format!("ai-box-test-{}-{number}", std::process::id()));
        for name in ["project", "data"] {
            fs::create_dir_all(top.join(name)).unwrap();
        }
        let top = top.canonicalize().unwrap();
        let project = Project {
            path: top.join("project"),
            inside: "/work/project".into(),
            config: top.join("config"),
            data: top.join("data"),
            home: top.join("home"),
            old_volume: "none".into(),
        };
        TestProject(project, top)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.path.join(name)
    }

    /// Writes a file. With a / at the end of the name, it only makes the folder.
    pub fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        if name.ends_with('/') {
            fs::create_dir_all(path).unwrap();
        } else {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }
}

impl Drop for TestProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.1);
    }
}
