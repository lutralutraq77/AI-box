//! The space of AI Box: making it, putting projects in, and removing what ai-box stored.

use std::fs;
use std::io::IsTerminal;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::engine::{Engine, base_file};
use crate::folder::{Project, is_plain};
use crate::limits::{self, Disk, GB, Memory, SMALLEST_SPACE};
use crate::names::Names;
use crate::walk::show;
use crate::{About, Result, say, session, stop, sys};

const AS_ROOT: &str = include_str!("../image/limits.sh");

/// Runs image/limits.sh with administrator rights. Without a terminal it only works if no password is needed.
fn as_root(args: &[&str]) -> Result<bool> {
    let mut sudo = Command::new("sudo");
    if !std::io::stdin().is_terminal() {
        sudo.arg("-n");
    }
    let status = sudo.args(["sh", "-c", AS_ROOT, "limits.sh"]).args(args).stdout(Stdio::null()).status();
    Ok(status.about("This needs administrator rights, but sudo isn't there")?.success())
}

/// `ai-box limits <GB of disk space> <GB of memory>`. Without numbers it puts back what was chosen before.
pub fn set_limits(names: &Names, space: Option<&str>, memory: Option<&str>) -> Result<()> {
    let size = match space.map(str::parse::<u64>) {
        None => 0,
        Some(Ok(size)) if size >= SMALLEST_SPACE => size,
        Some(_) => {
            return stop(format!("Give the disk space in whole GB, from {SMALLEST_SPACE}. Such as: ai-box limits 50"));
        }
    };
    let server = Memory::of_server()?;
    let memory = match memory {
        Some(text) => Memory::chosen(text, server)?,
        None => Memory::saved(names).unwrap_or(Memory::usual(server)),
    };
    let (disk, folder) = (names.disk.display().to_string(), names.space.display().to_string());
    let (user, group, size) = (names.user.to_string(), sys::group().to_string(), size.to_string());
    let settings = memory.settings();
    let mut args = vec!["set", &disk, &folder, &size, &user, &group, &names.slice];
    args.extend(settings.iter().map(String::as_str));
    say("This needs administrator rights once, so sudo may ask for your password.");
    if !as_root(&args)? {
        return stop("The limits couldn't be set. The reason is above.");
    }
    memory.save(names)?;
    limits::need_space(names)?;
    show_limits(names)
}

/// Each project in the space, with what it takes together with its chats.
fn projects(names: &Names) -> Vec<(PathBuf, u64)> {
    let all = fs::read_dir(names.projects()).into_iter().flatten().flatten().map(|entry| entry.path());
    let mut all: Vec<_> = all.map(|path| (path.clone(), used(&Project::at(names, path)))).collect();
    all.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
    all
}

/// What a project takes in the space, with Claude's home for it.
pub fn used(project: &Project) -> u64 {
    limits::size(&project.path) + limits::size(&project.home)
}

pub fn show_limits(names: &Names) -> Result<()> {
    limits::need_space(names)?;
    let disk = Disk::of(&names.space)?;
    println!("Disk space: {}, of which {} is free", limits::in_words(disk.total), limits::in_words(disk.free));
    if let Some(memory) = Memory::saved(names) {
        println!("Memory: {} for all boxes together", limits::in_words(memory.0 << 20));
    }
    println!("Projects, in {}:", names.projects().display());
    for (path, size) in projects(names) {
        println!("  {:>7}  {}", limits::in_words(size), show(path.strip_prefix(names.projects()).unwrap_or(&path)));
    }
    println!("More for all of AI Box: ai-box limits <GB of disk space> <GB of memory>");
    Ok(())
}

/// Makes sure that the group of all boxes has its limits. For Docker it belongs to the server, and sudo
/// set it. Podman's belongs to this user, and is new after every start of the server.
pub fn limit_boxes(engine: &Engine, names: &Names) -> Result<Memory> {
    let Some(memory) = Memory::saved(names) else { return stop(limits::NOT_SET) };
    if engine.is_podman() {
        let set = Command::new("systemctl")
            .args(["--user", "set-property", "--runtime", &names.slice])
            .args(memory.settings())
            .status();
        if !set.is_ok_and(|status| status.success()) {
            return stop("The limits on memory couldn't be set, so Claude wasn't started.");
        }
    }
    Ok(memory)
}

/// An empty folder for a new project.
pub fn new_project(names: &Names, name: &str) -> Result<PathBuf> {
    limits::need_space(names)?;
    if !is_plain(name) {
        return stop("Give the project a name of plain letters, numbers, and . _ or - between them.");
    }
    let path = names.projects().join(name);
    if path.exists() {
        return stop(format!("There is a project with this name already: {}", path.display()));
    }
    fs::create_dir(&path).about(path.display())?;
    Ok(path)
}

/// Copies a folder with everything in it, also what is hidden, and keeps links as they are.
fn copy(from: &Path, to: &Path) -> Result<()> {
    let status = Command::new("cp").args(["-a", "--reflink=auto", "--"]).args([from, to]).status().about("cp")?;
    sys::check_signals()?;
    if status.success() { Ok(()) } else { stop(format!("Couldn't copy {}. The reason is above.", show(from))) }
}

fn need_room(folder: &Path, needed: u64) -> Result<()> {
    let free = Disk::of(folder)?.free;
    if needed + needed / 20 < free {
        return Ok(());
    }
    stop(format!(
        "This needs {}, but there is only {} free in {}.",
        limits::in_words(needed),
        limits::in_words(free),
        folder.display()
    ))
}

/// Copies the project in the current folder into the space, with its chats and its sites. The old one stays
/// as it is. If its name is taken there, it gets a number behind it when `numbered`, or else nothing happens.
pub fn move_in(engine: &Engine, names: &Names, numbered: bool) -> Result<PathBuf> {
    limits::need_space(names)?;
    let old = match Project::look(names)? {
        (_, None) => return stop("This project is in the space of AI Box already."),
        (_, Some((kind, problem))) if kind != "outside" => return stop(problem),
        (project, _) => project,
    };
    if session::is_running(names, &old) {
        return stop("Claude is still running in this folder. Stop it first.");
    }
    let name = old.path.file_name().unwrap_or_default();
    let mut path = names.projects().join(name);
    let mut n = 1;
    while numbered && path.symlink_metadata().is_ok() {
        n += 1;
        let mut other = name.to_os_string();
        other.push(format!("-{n}"));
        path = names.projects().join(other);
    }
    if path.symlink_metadata().is_ok() {
        return stop(format!("There is a project with this name already: {}", show(&path)));
    }
    need_room(&names.space, limits::size(&old.path))?;
    let new = Project::at(names, path);

    // Under another name until everything is there, so that half a copy never looks like a project
    let half = names.space.join("tmp").join(format!("move-{}", std::process::id()));
    remove(&half)?;
    fs::create_dir(&half).about("Can't write in the space of AI Box")?;
    let done = copy(&old.path, &half.join("project")).and_then(|()| {
        fs::create_dir(half.join("home")).about("Can't write in the space of AI Box")?;
        copy_old_home(engine, names, &old, &half.join("home"))?;
        for (from, to) in [(&old.config, &new.config), (&old.data, &new.data)] {
            if from.exists() && !to.exists() {
                copy(from, to)?;
            }
        }
        remove(&new.home)?;
        fs::rename(half.join("home"), &new.home).about("Can't put the chats in place")?;
        fs::rename(half.join("project"), &new.path).about("Can't put the project in place")
    });
    let _ = remove(&half);
    done?;
    Ok(new.path)
}

/// Before there was a space, Claude's home was in the storage of Podman or Docker.
fn copy_old_home(engine: &Engine, names: &Names, old: &Project, to: &Path) -> Result<()> {
    if engine.ask(["volume", "inspect", &old.old_volume]).is_none() {
        return Ok(());
    }
    engine.need_image(names)?;
    let mut run = engine.command(["run", "--rm", "--pull", "never", "--network", "none", "--cap-drop", "ALL"]);
    run.args(["--security-opt", "no-new-privileges", "--security-opt", "label=disable"]);
    if engine.is_podman() {
        run.arg("--userns=keep-id");
    }
    let from = format!("type=volume,src={},dst=/from,readonly", old.old_volume);
    let to = format!("type=bind,src={},dst=/to", to.display());
    run.args(["--mount", &from, "--mount", &to, "--entrypoint", "cp", &names.image, "-a", "/from/.", "/to/"]);
    let status = run.stdout(Stdio::null()).status().about(&engine.name)?;
    if status.success() { Ok(()) } else { stop("Claude's chats couldn't be copied, so nothing was moved.") }
}

/// Opens everything in a folder for its owner. Programs in the box can close their files and folders, and
/// then nobody could copy or delete them.
fn open_up(path: &Path) -> Result<()> {
    let mut all = vec![path.to_path_buf()];
    while let Some(path) = all.pop() {
        let Ok(data) = fs::symlink_metadata(&path) else { continue };
        let mode = data.permissions().mode();
        let needed = if data.is_dir() { 0o700 } else { 0o400 };
        if (data.is_dir() || data.is_file()) && mode & needed != needed {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode | needed)).about(show(&path))?;
        }
        if data.is_dir() {
            all.extend(fs::read_dir(&path).about(show(&path))?.flatten().map(|entry| entry.path()));
        }
    }
    Ok(())
}

/// Deletes a file or folder that Claude could write in.
pub fn remove(path: &Path) -> Result<()> {
    open_up(path)?;
    match fs::symlink_metadata(path) {
        Err(_) => Ok(()),
        Ok(data) if data.is_dir() => fs::remove_dir_all(path).about(show(path)),
        Ok(_) => fs::remove_file(path).about(show(path)),
    }
}

/// Deletes Claude's chat history for one project.
pub fn forget(engine: &Engine, names: &Names, project: &Project) -> Result<()> {
    let exists = engine.ask(["volume", "inspect", &project.old_volume]).is_some();
    let in_use = session::is_running(names, project);
    if in_use || exists && engine.ask(["volume", "rm", &project.old_volume]).is_none() {
        return stop("Is Claude still running in this folder? Stop it first.");
    }
    remove(&project.home)?;
    if project.data.exists() {
        fs::remove_dir_all(&project.data).about(project.data.display())?;
    }
    say(
        "Deleted. Anthropic's own copy follows your privacy settings: https://claude.ai/settings/data-privacy-controls",
    );
    Ok(())
}

/// Copies every project out of the space, because the space goes away. Says where they are now.
fn bring_out(names: &Names) -> Result<Option<PathBuf>> {
    let all = projects(names);
    if all.is_empty() {
        return Ok(None);
    }
    need_room(&names.home, all.iter().map(|(path, _)| limits::size(path)).sum())?;
    let free = |to: &PathBuf| to.symlink_metadata().is_err();
    let to =
        (1..).map(|n| names.home.join(if n == 1 { "ai-box-projects".into() } else { format!("ai-box-projects-{n}") }));
    let to = to.into_iter().find(free).unwrap_or_default();
    say(format!("Copying your projects to {}", to.display()));
    fs::create_dir(&to).about(to.display())?;
    for (path, _) in all {
        open_up(&path)?;
        copy(&path, &to)?;
    }
    Ok(Some(to))
}

pub fn uninstall(engine: &Engine, names: &Names) -> Result<()> {
    let owner = format!("label=ai-box.owner={}", names.prefix);
    // The folder this was started in may go away
    std::env::set_current_dir("/")?;
    if limits::is_set(names) && !std::io::stdin().is_terminal() && !sudo_works() {
        return stop(
            "Giving back the disk space of AI Box needs administrator rights. In a terminal on the server, type: ai-box uninstall",
        );
    }
    for id in engine.ask(["ps", "-aq", "--filter", &owner]).unwrap_or_default().lines() {
        engine.ask(["rm", "-f", id]);
    }
    let mut projects = None;
    if limits::is_set(names) || Memory::saved(names).is_some() {
        limits::need_space(names)?;
        projects = bring_out(names)?;
        let (disk, folder) = (names.disk.display().to_string(), names.space.display().to_string());
        if !as_root(&["remove", &disk, &folder, &names.slice])? {
            return stop("The disk space couldn't be given back, so nothing else was removed. The reason is above.");
        }
    }
    let start = format!("{}-", names.prefix);
    let mut kept = Vec::new();
    for volume in engine.ask(["volume", "ls", "-q"]).unwrap_or_default().lines() {
        if volume.starts_with(&start) && engine.ask(["volume", "rm", volume]).is_none() {
            kept.push(volume.to_string());
        }
    }
    if !kept.is_empty() {
        return stop(format!("Couldn't delete these chat histories, so nothing else was removed: {}", kept.join(" ")));
    }
    engine.ask(["image", "rm", "-f", &names.image]);
    if let Ok(base) = fs::read_to_string(base_file(names)) {
        engine.ask(["image", "rm", &base]);
    }

    let link = names.home.join(".local/bin/ai-box");
    if fs::read_link(&link).is_ok_and(|to| to.starts_with(&names.data)) {
        fs::remove_file(&link).about(link.display())?;
    }
    for folder in [&names.config, &names.data] {
        if folder.exists() {
            fs::remove_dir_all(folder).about(folder.display())?;
        }
    }
    match projects {
        Some(to) => say(format!("Removed. Your projects are in {} now.", to.display())),
        None => say("Removed. Your projects weren't touched."),
    }
    say("The sign-in token still exists at Anthropic until you end it: https://claude.ai/settings/claude-code");
    if !engine.is_podman() {
        say("Docker may keep some build files. To clear those of all your projects: docker builder prune");
    }
    Ok(())
}

fn sudo_works() -> bool {
    Command::new("sudo").args(["-n", "true"]).stderr(Stdio::null()).status().is_ok_and(|status| status.success())
}

/// What a page shows about the space: all of it in bytes, and what to begin with if there is none.
pub fn for_program(names: &Names) -> Result<(Disk, Option<u64>)> {
    if limits::is_set(names) {
        return Ok((Disk::of(&names.space)?, None));
    }
    let disk = Disk::of(Path::new("/var/lib"))?;
    let size = limits::suggested(disk.free);
    Ok((disk, size.map(|size| size * GB)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestProject;

    #[test]
    fn closed_files_can_be_copied_and_removed() {
        let test = TestProject::new();
        test.write("a/b/c", "x");
        std::os::unix::fs::symlink("/etc", test.path("a/link")).unwrap();
        for (name, mode) in [("a/b/c", 0o000), ("a/b", 0o500), ("a", 0o000)] {
            fs::set_permissions(test.path(name), fs::Permissions::from_mode(mode)).unwrap();
        }
        open_up(&test.0.path).unwrap();
        for (name, mode) in [("a/b/c", 0o400), ("a/b", 0o700), ("a", 0o700)] {
            assert_eq!(fs::metadata(test.path(name)).unwrap().permissions().mode() & 0o777, mode, "{name}");
        }
        copy(&test.path("a"), &test.path("copy")).unwrap();
        assert_eq!(fs::read_to_string(test.path("copy/b/c")).unwrap(), "x");
        fs::set_permissions(test.path("a/b"), fs::Permissions::from_mode(0o000)).unwrap();
        remove(&test.path("a")).unwrap();
        assert!(!test.path("a").exists() && Path::new("/etc/passwd").exists());
        remove(&test.path("never")).unwrap();
    }
}
