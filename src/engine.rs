//! Podman or Docker: finding one that works, and building the box with it.

use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::names::Names;
use crate::{About, Result, say, sha256, stop, sys, tools};

const CONTAINERFILE: &str = include_str!("../image/Containerfile");
const SETTINGS: &str = include_str!("../image/managed-settings.json");
const OLDEST_PODMAN: (u32, u32) = (4, 3);

pub struct Engine {
    pub name: String,
}

/// The first two numbers of a version.
fn version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().split('.').map(|part| part.parse().ok());
    Some((parts.next()??, parts.next()??))
}

const NOT_AS_ROOT: &str = "Don't run this as root: a program that breaks out would own the server. \
             Make a normal user with: adduser <name>";

/// The same as `problem`, for Podman. It asks for `info` only once: on Debian and Ubuntu, Podman looks up the
/// package of each of its programs for that, which takes seconds on a slow server.
fn podman_problem(podman: &Engine) -> Option<(&'static str, String)> {
    let found = podman.ask(["version", "--format", "{{.Client.Version}}"]).unwrap_or_default();
    if version(&found).is_none_or(|found| found < OLDEST_PODMAN) {
        return Some(("old", format!("Podman {} is too old (4.3 or newer is needed).", found.trim())));
    }
    let found = "{{.Host.CgroupManager}} {{.Host.CgroupsVersion}} {{.Host.CgroupControllers}}";
    match podman.ask(["info", "--format", found]) {
        None => Some(("broken", "Podman is installed but doesn't work. See: podman info".to_string())),
        Some(found) => (!can_limit(&found)).then(|| no_limits("Podman")),
    }
}

/// Why this one can't be used, if so: one word for programs, and a sentence for you.
fn problem(engine: &Engine) -> Option<(&'static str, String)> {
    if engine.is_podman() {
        return podman_problem(engine);
    }
    let works = engine.ask(["info"]).is_some();
    if !works {
        return Some(("closed", "Docker is installed but you can't use it. See: docker info".to_string()));
    }
    if engine.ask(["info", "--format", "{{.DockerRootDir}}"]).is_none_or(|root| is_snap(&root)) {
        return Some((
            "snap",
            "Docker is installed as a snap, which can't open the folders that ai-box needs. Install Podman, or \
             Docker's ordinary package: https://docs.docker.com/engine/install"
                .to_string(),
        ));
    }
    let found = "{{.CgroupDriver}} {{.CgroupVersion}} memory pids";
    if !can_limit(&engine.ask(["info", "--format", found]).unwrap_or_default()) {
        return Some(no_limits("Docker"));
    }
    let security = engine.ask(["info", "--format", "{{.SecurityOptions}}"]);
    // Its user in the box would be the administrator of the box
    security
        .is_none_or(|text| text.contains("rootless"))
        .then(|| ("rootless", "Docker without administrator rights isn't supported. Install Podman.".to_string()))
}

fn no_limits(name: &str) -> (&'static str, String) {
    let text = format!(
        "{name} can't limit the memory of a box here. That needs a server that starts with systemd and has cgroup \
         version 2, as Debian 12, Ubuntu 22.04 and Fedora have, and a normal sign-in instead of su or sudo."
    );
    ("unlimited", text)
}

/// Whether it can put boxes in a group with limits: who makes the groups, which version, and what can be
/// limited.
fn can_limit(found: &str) -> bool {
    let mut words = found.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty());
    let (by, version, what) = (words.next(), words.next(), words.collect::<Vec<_>>());
    by == Some("systemd") && matches!(version, Some("2" | "v2")) && what.contains(&"memory") && what.contains(&"pids")
}

/// Whether Docker keeps its things where a snap has to.
fn is_snap(root: &str) -> bool {
    root.starts_with("/var/snap/")
}

fn installed(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// Every engine that is installed, in the order they are tried, with why it can't be used.
fn candidates() -> impl Iterator<Item = (Engine, Option<(&'static str, String)>)> {
    let choice = std::env::var("AI_BOX_ENGINE").unwrap_or("podman docker".to_string());
    let names: Vec<String> = choice.split_whitespace().filter(|name| installed(name)).map(str::to_string).collect();
    names.into_iter().map(|name| {
        let engine = Engine { name };
        let problem = problem(&engine);
        (engine, problem)
    })
}

/// The same as `find` for programs. If none works, the reasons: a word and a sentence for each.
pub fn look(names: &Names) -> std::result::Result<Engine, Vec<(&'static str, String)>> {
    if names.user == 0 {
        return Err(vec![("root", NOT_AS_ROOT.to_string())]);
    }
    let mut problems = Vec::new();
    for (engine, problem) in candidates() {
        match problem {
            None => return Ok(engine),
            Some(problem) => problems.push(problem),
        }
    }
    Err(problems)
}

/// For what needs no limits, such as removing AI Box: an engine without them will do.
pub fn find_for_cleaning(names: &Names) -> Result<Engine> {
    let mut all = candidates();
    match all.find(|(_, problem)| problem.as_ref().is_none_or(|(kind, _)| *kind == "unlimited")) {
        Some((engine, _)) if names.user != 0 => Ok(engine),
        _ => find(names),
    }
}

pub fn find(names: &Names) -> Result<Engine> {
    if names.user == 0 {
        return stop(NOT_AS_ROOT);
    }
    for (engine, problem) in candidates() {
        match problem {
            None => return Ok(engine),
            Some((_, problem)) => say(problem),
        }
    }
    stop("Podman is needed. On Debian or Ubuntu: sudo apt install podman   On Fedora: sudo dnf install podman")
}

impl Engine {
    pub fn command<S: AsRef<OsStr>>(&self, args: impl IntoIterator<Item = S>) -> Command {
        let mut command = Command::new(&self.name);
        command.args(args);
        command
    }

    /// Runs a command without showing anything. Its output, or nothing if it failed.
    pub fn ask<S: AsRef<OsStr>>(&self, args: impl IntoIterator<Item = S>) -> Option<String> {
        let output = self.command(args).stdin(Stdio::null()).output().ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    pub fn is_podman(&self) -> bool {
        self.name == "podman"
    }

    /// The image the box is made from, when it isn't the usual one.
    fn other_base() -> Option<String> {
        std::env::var("AI_BOX_BASE").ok().filter(|base| !base.is_empty())
    }

    /// Tells whether a box was built from this very program.
    fn source(tools: &[String]) -> Result<(Vec<u8>, String)> {
        let program = fs::read(std::env::current_exe()?).about("Can't read ai-box itself")?;
        let about = tools::about(tools);
        let all = [&program, CONTAINERFILE.as_bytes(), SETTINGS.as_bytes(), about.as_bytes()].concat();
        let id = sha256::hex(&all)[..16].to_string();
        Ok((program, id))
    }

    /// Builds the box with other tools than the ones that were picked before.
    pub fn build_with(&self, names: &Names, tools: &[String]) -> Result<()> {
        self.build(names, tools, false)
    }

    /// Boxes that a newer one replaced. One that is still in use stays until the next time.
    pub fn remove_old_images(&self, names: &Names) {
        self.ask(["image", "prune", "-f", "--filter", &format!("label=ai-box.owner={}", names.prefix)]);
    }

    fn build(&self, names: &Names, tools: &[String], fresh: bool) -> Result<()> {
        let id = || self.ask(["image", "inspect", &names.image, "--format", "{{.Id}}"]);
        let old = id();
        let usual = CONTAINERFILE.lines().find_map(|line| line.strip_prefix("ARG BASE=")).unwrap_or_default();
        let other = Self::other_base();
        let base = other.as_deref().unwrap_or(usual);
        fs::create_dir_all(&names.data).about(names.data.display())?;
        // Remember if this download is ours, to clean it up at the end
        if self.ask(["image", "inspect", base]).is_none() {
            fs::write(base_file(names), base).about("Can't store which image was downloaded")?;
        }

        let (program, source) = Self::source(tools)?;
        let folder = TempFolder::new(names, "build")?;
        let write = |name: &str, data: &[u8]| fs::write(folder.path.join(name), data).about(name);
        write("Containerfile", CONTAINERFILE.as_bytes())?;
        write("managed-settings.json", SETTINGS.as_bytes())?;
        write("about.md", tools::about(tools).as_bytes())?;
        write("ai-box", &program)?;

        let mut build = self.command(["build", "-t", &names.image, "-f"]);
        build.arg(folder.path.join("Containerfile"));
        for value in [
            format!("BASE={base}"),
            format!("BOX_UID={}", names.user),
            format!("BOX_GID={}", sys::group()),
            format!("TOOLS={}", tools::packages(tools)),
        ] {
            build.args(["--build-arg", &value]);
        }
        build.args(["--label", &format!("ai-box.source={source}")]);
        build.args(["--label", &format!("ai-box.owner={}", names.prefix)]);
        if fresh {
            build.arg("--no-cache");
            if other.is_none() {
                build.arg("--pull");
            }
        }
        let status = build.arg(&folder.path).stdout(std::io::stderr()).status().about(&self.name)?;
        sys::check_signals()?;
        if !status.success() {
            return stop("Building the box failed. The reason is above.");
        }
        // One from before there was a label
        if let Some(old) = old.filter(|old| Some(old) != id().as_ref()) {
            self.ask(["image", "rm", &old]);
        }
        self.remove_old_images(names);
        Ok(())
    }

    /// Whether there is a box, built from this very program and with the tools that were picked.
    pub fn has_image(&self, names: &Names) -> Result<bool> {
        let label = r#"{{index .Config.Labels "ai-box.source"}}"#;
        let have = self.ask(["image", "inspect", &names.image, "--format", label]);
        Ok(have.is_some() && have == Some(Self::source(&tools::chosen(names))?.1))
    }

    /// Which Claude Code is in the box.
    pub fn claude_version(&self, names: &Names) -> Option<String> {
        let run = ["run", "--rm", "--pull", "never", "--network", "none", "--entrypoint", "claude"];
        self.ask(run.into_iter().chain([names.image.as_str(), "--version"]))
    }

    /// Builds the box if there is none, or if it belongs to another version of this program.
    pub fn need_image(&self, names: &Names) -> Result<()> {
        if self.has_image(names)? {
            return Ok(());
        }
        say("Building the box. This happens once and takes a few minutes.");
        self.build(names, &tools::chosen(names), false)
    }

    pub fn update(&self, names: &Names) -> Result<()> {
        self.build(names, &tools::chosen(names), true)?;
        match self.claude_version(names) {
            Some(version) => say(format!("Done: {version}")),
            None => return stop("The new box doesn't work. Try again: ai-box update"),
        }
        Ok(())
    }
}

/// Holds the name of the image that was downloaded to build the box.
pub fn base_file(names: &Names) -> PathBuf {
    names.data.join("base-image")
}

/// A folder that is gone when it is no longer needed.
pub struct TempFolder {
    pub path: PathBuf,
}

impl TempFolder {
    pub fn new(names: &Names, kind: &str) -> Result<TempFolder> {
        let random = fs::read_to_string("/proc/sys/kernel/random/uuid").about("Can't make a random name")?;
        let path = names.data.join(format!("{kind}.{}", &random[..8]));
        fs::create_dir_all(&names.data).about(names.data.display())?;
        fs::create_dir(&path).about(path.display())?;
        Ok(TempFolder { path })
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestProject;

    #[test]
    fn docker_from_a_snap() {
        assert!(is_snap("/var/snap/docker/common/var-lib-docker"));
        assert!(!is_snap("/var/lib/docker") && !is_snap("/srv/var/snap/docker"));
    }

    #[test]
    fn who_can_limit_a_box() {
        assert!(can_limit("systemd v2 [cpu memory pids]") && can_limit("systemd 2 memory pids"));
        for not in ["", "cgroupfs 2 memory pids", "systemd 1 memory pids", "systemd v2 [cpu]", "systemd v2 [memory]"] {
            assert!(!can_limit(not), "{not}");
        }
    }

    #[test]
    fn podman_is_asked_for_its_slow_info_only_once() {
        let project = TestProject::new();
        let ask = |version: &str, info: &str| {
            let script =
                format!("#!/bin/sh\necho $1 >>\"$0.log\"\n[ $1 = info ] || {{ echo {version}; exit; }}\n{info}\n");
            project.write("script", &script);
            project.write("podman.log", "");
            // Another program puts it there: one that this one still has open for writing can't be started
            let mut install = Command::new("install");
            assert!(install.arg(project.path("script")).arg(project.path("podman")).status().unwrap().success());
            let name = project.path("podman").display().to_string();
            podman_problem(&Engine { name }).map(|(kind, _)| kind)
        };
        assert_eq!(ask("4.9.3", "echo 'systemd v2 [cpu memory pids]'"), None);
        let asked = fs::read_to_string(project.path("podman.log")).unwrap();
        assert_eq!(asked.lines().filter(|line| *line == "info").count(), 1, "{asked}");
        assert_eq!(ask("4.9.3", "echo 'cgroupfs v2 [memory pids]'"), Some("unlimited"));
        assert_eq!(ask("4.9.3", "exit 1"), Some("broken"));
        assert_eq!(ask("3.4.4", "exit 1"), Some("old"));
    }

    #[test]
    fn versions() {
        assert_eq!(version("4.9.3\n"), Some((4, 9)));
        assert_eq!(version("5.10.0-rc1"), Some((5, 10)));
        assert_eq!(version(""), None);
        assert!(version("3.4.4") < Some(OLDEST_PODMAN) && version("4.3.1") >= Some(OLDEST_PODMAN));
        assert!(version("4.10.0") >= Some(OLDEST_PODMAN));
    }
}
