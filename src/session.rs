//! One session: the guard in one container, Claude in the other, and cleaning up after both.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{BufRead, IsTerminal, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::engine::{Engine, TempFolder};
use crate::folder::{Project, check_mount};
use crate::limits::{self, Memory};
use crate::names::Names;
use crate::walk::{show, walk};
use crate::{About, Result, Stop, engine, entry, git, json, say, screen, secrets, sites, stop, store, sys};

const TOKEN: &str = "CLAUDE_CODE_OAUTH_TOKEN";
/// The sites that are open for this session only
const ONCE: &str = "rules/this-session";
/// The exit code when a file with secrets changed and the box was stopped
pub const SECRET_CHANGED: u8 = 96;
/// What Linux says when it ended a program that wanted too much memory
const OUT_OF_MEMORY: u8 = 137;
const PROXY: &str = "http://127.0.0.1:3128";
/// Where the program is inside the box
const PROGRAM: &str = "/usr/local/lib/ai-box/ai-box";

/// Options for Podman or Docker.
#[derive(Default)]
struct Options(Vec<OsString>);

impl Options {
    fn add<S: Into<OsString>>(&mut self, args: impl IntoIterator<Item = S>) {
        self.0.extend(args.into_iter().map(Into::into));
    }

    fn mount(&mut self, outside: &Path, inside: &Path, read_only: bool) -> Result<()> {
        check_mount(outside)?;
        let end = if read_only { ",readonly" } else { "" };
        self.add(["--mount".into(), format!("type=bind,src={},dst={}{end}", outside.display(), inside.display())]);
        Ok(())
    }

    fn set(&mut self, name: &str, value: &str) {
        self.add(["--env".to_string(), format!("{name}={value}")]);
    }
}

struct Session<'a> {
    engine: &'a Engine,
    names: &'a Names,
    project: &'a Project,
    folder: TempFolder,
    /// What the box writes to /tmp, in the space of AI Box
    temporary: PathBuf,
    memory: Memory,
    /// The start of both containers' names
    name: String,
    hidden: BTreeSet<PathBuf>,
    hidden_numbers: Vec<Option<(u64, u64)>>,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        // One at a time: Podman stops at the first one that is already gone
        for part in ["box", "guard"] {
            self.engine.ask(["rm", "-f", &format!("{}-{part}", self.name)]);
        }
        let _ = store::remove(&self.temporary);
    }
}

/// Whether this process is an ai-box that is still working.
fn still_running(pid: &str) -> bool {
    let pid = pid.trim();
    let line = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let program = line.split(|byte| *byte == 0).next().unwrap_or_default();
    !pid.is_empty() && Path::new(OsStr::from_bytes(program)).file_name() == Some(OsStr::new("ai-box"))
}

/// The folders of the sessions that work on this project now.
fn sessions(names: &Names, project: &Project) -> Vec<PathBuf> {
    let read = |path: PathBuf| fs::read(path).unwrap_or_default();
    fs::read_dir(&names.data)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().as_bytes().starts_with(b"session."))
        .map(|entry| entry.path())
        .filter(|folder| read(folder.join("project")) == project.path.as_os_str().as_bytes())
        .filter(|folder| still_running(&String::from_utf8_lossy(&read(folder.join("pid")))))
        .collect()
}

/// The sites that this session's guard lets through without asking the project's list.
fn write_always(session: &Path, project: &Project) -> Result<()> {
    let always: String = sites::always(project).iter().map(|site| format!("{site}\n")).collect();
    fs::write(session.join("rules/always"), always).about("Can't store the list of sites")
}

/// Puts a new list of sites in place, also for the sessions that work on this project now.
pub fn replace_sites(names: &Names, project: &Project, list: &str) -> Result<()> {
    sites::replace(project, list)?;
    sessions(names, project).iter().try_for_each(|session| write_always(session, project))
}

pub fn is_running(names: &Names, project: &Project) -> bool {
    !sessions(names, project).is_empty()
}

/// Opens a site for the sessions that work on this project now, and for no later one.
pub fn allow_once(names: &Names, project: &Project, site: &str) -> Result<()> {
    if !sites::is_rule(site) {
        return stop("Give only the site's name, such as github.com.");
    }
    let sessions = sessions(names, project);
    if sessions.is_empty() {
        return stop("Claude isn't running in this folder.");
    }
    for folder in sessions {
        let file = fs::OpenOptions::new().append(true).create(true).open(folder.join(ONCE));
        file.and_then(|mut file| file.write_all(format!("{site}\n").as_bytes())).about("Can't open the site")?;
    }
    Ok(())
}

/// What the guard has written: of the sessions that work now, or else of the last one. Nothing if
/// there was none.
pub fn guard_log(names: &Names, project: &Project) -> Option<String> {
    let sessions = sessions(names, project);
    if sessions.is_empty() {
        return fs::read_to_string(log_file(project)).ok();
    }
    Some(sessions.iter().filter_map(|folder| fs::read_to_string(folder.join("log/log")).ok()).collect())
}

/// Removes what an earlier session left when it was cut off, for example by a power cut.
fn remove_leftovers(engine: &Engine, names: &Names) {
    let owner = format!("label=ai-box.owner={}", names.prefix);
    for id in engine.ask(["ps", "-aq", "--filter", &owner]).unwrap_or_default().lines() {
        let label = r#"{{index .Config.Labels "ai-box.pid"}}"#;
        if !still_running(&engine.ask(["inspect", id, "--format", label]).unwrap_or_default()) {
            engine.ask(["rm", "-f", id]);
        }
    }
    for entry in fs::read_dir(&names.data).into_iter().flatten().flatten() {
        let session = entry.file_name().as_bytes().starts_with(b"session.");
        if session && !still_running(&fs::read_to_string(entry.path().join("pid")).unwrap_or_default()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    for entry in fs::read_dir(names.space.join("tmp")).into_iter().flatten().flatten() {
        // A copy that is still being made
        let name = entry.file_name();
        if name.as_bytes().strip_prefix(b"move-").is_some_and(|pid| still_running(&String::from_utf8_lossy(pid))) {
            continue;
        }
        // Named after the folder of its session
        let mut session = OsString::from("session.");
        session.push(name);
        if !names.data.join(session).exists() {
            let _ = store::remove(&entry.path());
        }
    }
}

impl<'a> Session<'a> {
    fn new(engine: &'a Engine, names: &'a Names, project: &'a Project) -> Result<Session<'a>> {
        sys::catch_signals();
        limits::need_space(names)?;
        let memory = store::limit_boxes(engine, names)?;
        for folder in [&project.data, &project.config] {
            fs::create_dir_all(folder).about(folder.display())?;
        }
        engine.need_image(names)?;
        remove_leftovers(engine, names);
        let folder = TempFolder::new(names, "session")?;
        fs::write(folder.path.join("pid"), std::process::id().to_string()).about("Can't store the session")?;
        fs::write(folder.path.join("project"), project.path.as_os_str().as_bytes()).about("Can't store the session")?;
        let random = folder.path.extension().unwrap_or_default().to_string_lossy().into_owned();
        let session = Session {
            engine,
            names,
            project,
            folder,
            temporary: names.space.join("tmp").join(&random),
            memory,
            name: format!("{}-{random}", names.prefix),
            hidden: BTreeSet::new(),
            hidden_numbers: Vec::new(),
        };
        for folder in [project.home.clone(), session.temporary.join("tmp"), session.temporary.join("var")] {
            fs::create_dir_all(&folder).about("Can't write in the space of AI Box")?;
        }
        session.start_guard()?;
        session.check_limits()?;
        Ok(session)
    }

    /// The guard is in the group of all boxes. If that has its limits, Claude's container gets them too.
    fn check_limits(&self) -> Result<()> {
        let guard = format!("{}-guard", self.name);
        let pid = self.engine.ask(["inspect", &guard, "--format", "{{.State.Pid}}"]).unwrap_or_default();
        if !limits::check_group(&pid, &self.names.slice, self.memory)? {
            say("This server doesn't let ai-box limit processor time, so a busy box can slow other things down.");
        }
        if limits::Disk::of(&self.names.space)?.is_almost_full() {
            say("The space of AI Box is almost full. To see what takes it: ai-box limits");
        }
        Ok(())
    }

    /// Options for every container: no administrator rights and no way to get them, nothing to write on
    /// but what is mounted, and the limits.
    fn options(&self) -> Options {
        let mut options = Options::default();
        options.add(["--rm", "--pull", "never", "--stop-timeout", "1", "--cap-drop", "ALL"]);
        options.add(["--security-opt", "no-new-privileges"]);
        // SELinux would stop the box from reading the project. The other walls stay up.
        options.add(["--security-opt", "label=disable"]);
        options.add(["--user".to_string(), format!("{}:{}", self.names.user, sys::group())]);
        options.add(["--label".to_string(), format!("ai-box.owner={}", self.names.prefix)]);
        options.add(["--label".to_string(), format!("ai-box.pid={}", std::process::id())]);
        options.add(["--read-only", "--cgroup-parent", &self.names.slice]);
        options.add(["--pids-limit", &limits::PROCESSES_IN_A_BOX.to_string()]);
        let memory = format!("{}m", self.memory.0);
        options.add(["--memory", &memory, "--memory-swap", &memory]);
        // What is left of a crashed program would be written by the server, outside the limits
        options.add(["--ulimit", "core=0:0"]);
        if self.engine.is_podman() {
            options.add(["--userns=keep-id", "--http-proxy=false", "--read-only-tmpfs=false"]);
        }
        options
    }

    fn start_guard(&self) -> Result<()> {
        let folder = &self.folder.path;
        for name in ["net", "log", "rules"] {
            fs::create_dir(folder.join(name)).about(name)?;
        }
        write_always(folder, self.project)?;

        let mut options = self.options();
        options.add(["-d", "--name", &format!("{}-guard", self.name)]);
        options.mount(&folder.join("net"), Path::new("/net"), false)?;
        options.mount(&folder.join("log"), Path::new("/log"), false)?;
        options.mount(&folder.join("rules"), Path::new("/rules"), true)?;
        options.mount(&self.project.config, Path::new("/project-rules"), true)?;
        options.add(["--entrypoint", PROGRAM, &self.names.image]);
        options.add(["guard", "/net/guard", "/log/log", "/rules/always", "/project-rules/allowed-sites"]);
        options.add([format!("/{ONCE}")]);
        let status = self.engine.command(["run"]).args(options.0).stdout(Stdio::null()).status();
        sys::check_signals()?;
        if !status.is_ok_and(|status| status.success()) {
            return stop("The network guard didn't start, so Claude wasn't started either.");
        }
        for _ in 0..150 {
            if folder.join("net/guard").exists() {
                return Ok(());
            }
            sys::check_signals()?;
            thread::sleep(Duration::from_millis(100));
        }
        let _ = self.engine.command(["logs", &format!("{}-guard", self.name)]).stdout(std::io::stderr()).status();
        stop("The network guard doesn't answer, so Claude wasn't started.")
    }

    /// The options for the container that Claude runs in.
    fn box_options(&mut self) -> Result<Options> {
        let run = Path::new(entry::FOLDER);
        let project = self.project;
        let folder = &self.folder.path;
        let mut options = self.options();
        options.add(["--network", "none", "--hostname", "ai-box", "--name", &format!("{}-box", self.name)]);
        // Or the server would keep everything that the box ever printed
        options.add(["--log-driver", "none"]);
        // Shared memory, which browsers use. It counts as memory of the box.
        options.add(["--tmpfs", "/dev/shm:rw,nosuid,nodev,size=1g,mode=1777"]);
        options.mount(&project.home, Path::new("/home/claude"), false)?;
        for (outside, inside) in [("tmp", "/tmp"), ("var", "/var/tmp")] {
            options.mount(&self.temporary.join(outside), Path::new(inside), false)?;
        }
        options.mount(&project.path, &project.inside, false)?;
        options.mount(&folder.join("net"), &run.join("net"), true)?;
        options.add([OsStr::new("--workdir"), project.inside.as_os_str()]);
        options.set("HOME", "/home/claude");
        options.set("LANG", "C.UTF-8");
        options.set("TERM", &std::env::var("TERM").unwrap_or("xterm-256color".to_string()));
        options.set("COLORTERM", &std::env::var("COLORTERM").unwrap_or_default());
        for name in ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"] {
            options.set(name, PROXY);
        }
        for name in ["NO_PROXY", "no_proxy"] {
            options.set(name, "localhost,127.0.0.1,::1");
        }
        options.set("NODE_USE_ENV_PROXY", "1");
        for who in ["AUTHOR", "COMMITTER"] {
            options.set(&format!("GIT_{who}_NAME"), "ai-box");
            options.set(&format!("GIT_{who}_EMAIL"), "ai-box@localhost");
        }
        // Only the name: the value is taken from this program's child, so that no list of processes shows it
        options.add(["--env", TOKEN]);

        let entries = walk(&project.path)?;
        self.lock_git(&entries, &mut options)?;

        // An empty file over each file with secrets
        let empty = folder.join("empty");
        fs::write(&empty, "").about("Can't make the empty file")?;
        self.hidden = secrets::find(&project.path, &entries)?;
        self.hidden_numbers = secrets::numbers(&self.hidden);
        let mut list = Vec::new();
        for file in &self.hidden {
            check_mount(file)?;
            let inside = project.inside(file);
            options.mount(&empty, &inside, true)?;
            list.extend(inside.as_os_str().as_bytes());
            list.push(0);
        }
        fs::write(folder.join("hidden"), list).about("Can't store the list of hidden files")?;
        options.mount(&folder.join("hidden"), &run.join("hidden"), true)?;
        Ok(options)
    }

    /// git's settings and hooks can't be changed from inside. The git folder itself is mounted too: that
    /// stops Claude from moving it away and making a new one.
    fn lock_git(&self, entries: &[crate::walk::Entry], options: &mut Options) -> Result<()> {
        let is_link = |path: &Path| fs::symlink_metadata(path).is_ok_and(|data| data.is_symlink());
        // In order, so that a folder comes before what is in it
        for dir in git::folders(entries) {
            let hooks = dir.join("hooks");
            if is_link(&hooks) || git::SETTINGS.iter().any(|name| is_link(&dir.join(name))) {
                return stop(format!(
                    "git's hooks or settings are links in {}. ai-box can't protect that. \
                     If you didn't make them, delete that folder.",
                    show(&dir)
                ));
            }
            fs::create_dir_all(&hooks).about(show(&hooks))?;
            // A bare repository can be the project folder itself, which is mounted already
            if dir != self.project.path {
                options.mount(&dir, &self.project.inside(&dir), false)?;
            }
            options.mount(&hooks, &self.project.inside(&hooks), true)?;
            for file in git::SETTINGS.map(|name| dir.join(name)).iter().filter(|file| file.is_file()) {
                options.mount(file, &self.project.inside(file), true)?;
            }
        }
        for entry in git::pointers(entries).filter(|entry| entry.kind.is_file()) {
            options.mount(&entry.path, &self.project.inside(&entry.path), true)?;
        }
        Ok(())
    }

    /// Runs a program in the box, connected to your terminal. Returns its exit code.
    fn run(&self, options: Options, program: &str, args: &[OsString], token: Option<&str>) -> Result<u8> {
        let mut command = self.engine.command(["run", "-i"]);
        if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
            command.arg("-t");
        }
        command.args(options.0).args([&self.names.image, program]).args(args).env_remove(TOKEN);
        if let Some(token) = token {
            command.env(TOKEN, token);
        }
        let code = self.watch(command.spawn().about(&self.engine.name)?)?;
        if code == OUT_OF_MEMORY {
            say(format!(
                "Linux ended the box, most likely because it needed more than the {} GB of memory that all boxes \
                 share. To change that: ai-box limits",
                self.memory.0 / 1024
            ));
        }
        Ok(code)
    }

    /// Waits for the box to end, and stops it when a secret file changes. Returns its exit code.
    fn watch(&self, mut child: Child) -> Result<u8> {
        let mut looked = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                let code = status.code().or(status.signal().map(|signal| 128 + signal)).unwrap_or(1);
                return Ok(code as u8);
            }
            // The connection to the server is gone, for example. Cleaning up stops the box.
            sys::check_signals()?;
            if looked.elapsed() > Duration::from_millis(500) {
                looked = Instant::now();
                // Most editors save by putting a new file in place of the old one. Linux then takes the
                // empty cover off, and Claude could read the new one.
                if secrets::numbers(&self.hidden) != self.hidden_numbers {
                    // Again and again, because the box may only just be starting
                    while child.try_wait()?.is_none() {
                        sys::check_signals()?;
                        self.engine.ask(["kill", &format!("{}-box", self.name)]);
                        thread::sleep(Duration::from_millis(100));
                    }
                    say(
                        "Stopped, because a file with secrets was changed or removed on the server, and Claude could have read",
                    );
                    let text = "the new one. To go on where you were: ai-box --continue".to_string();
                    return Err(Stop { code: SECRET_CHANGED, text });
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn log(&self) -> String {
        fs::read_to_string(self.folder.path.join("log/log")).unwrap_or_default()
    }
}

/// Starts Claude, or another program, in the box.
pub fn start(names: &Names, project: &Project, program: &str, args: &[OsString]) -> Result<u8> {
    let engine = engine::find(names)?;
    let read_token = || fs::read_to_string(names.token()).unwrap_or_default().trim().to_string();
    if program == "claude" && read_token().is_empty() {
        login(names, &engine)?;
    }
    let mut session = Session::new(&engine, names, project)?;
    let options = session.box_options()?;
    if !session.hidden.is_empty() {
        say(format!("Hidden from Claude: {} file(s) with secrets.", session.hidden.len()));
    }
    let entries = walk(&project.path)?;
    git::check_passwords(&entries)?;
    // From a session that was cut off
    git::report(project);
    git::remember(project, &entries)?;

    let result = session.run(options, program, args, Some(&read_token()));

    let log = session.log();
    let _ = fs::write(log_file(project), &log);
    let blocked: BTreeSet<String> = log
        .lines()
        .filter_map(|line| line.strip_prefix("blocked\t")?.split_once('\t'))
        .map(|(site, reason)| format!("  {site} ({reason})"))
        .collect();
    if !blocked.is_empty() {
        say("Blocked in this session:");
        blocked.iter().for_each(|line| eprintln!("{line}"));
        say("To let this project reach a site: ai-box allow <site>");
    }
    // After a lost connection nobody would see the warning, so it is kept for the next start
    sys::check_signals()?;
    git::report(project);
    // Another session here still has to compare with it
    if sessions(names, project).len() < 2 {
        git::forget_saved(project);
    }
    result
}

fn log_file(project: &Project) -> PathBuf {
    project.data.join("last-network-log")
}

pub fn show_log(project: &Project) -> Result<()> {
    let Ok(log) = fs::read_to_string(log_file(project)) else {
        return stop("There is no log for this folder yet.");
    };
    let lines: Vec<&str> = log.lines().filter(|line| !line.starts_with("started")).collect();
    for line in lines.iter().collect::<BTreeSet<_>>() {
        let count = lines.iter().filter(|other| other == &line).count();
        let parts: Vec<&str> = line.split('\t').collect();
        let reason = parts.get(2).filter(|reason| !reason.is_empty()).map(|reason| format!("  ({reason})"));
        println!("{count:7} {}  {}{}", parts[0], parts.get(1).unwrap_or(&""), reason.unwrap_or_default());
    }
    Ok(())
}

/// Reads a line that stays invisible. A long token may have been copied over several lines.
fn read_invisible() -> Result<String> {
    let echo = |setting: &str| Command::new("stty").arg(setting).status().about("stty");
    echo("-echo")?;
    let mut text = String::new();
    // Looks before it reads, because Ctrl-C can't end a read that is waiting
    while sys::check_signals().is_ok() && (text.is_empty() || sys::input_waits(300)) {
        if sys::input_waits(300) && std::io::stdin().read_line(&mut text)? == 0 {
            break;
        }
    }
    echo("echo")?;
    eprintln!();
    sys::check_signals()?;
    Ok(text.split_whitespace().collect())
}

pub fn login(names: &Names, engine: &Engine) -> Result<()> {
    if !std::io::stdin().is_terminal() {
        return stop("Signing in needs a terminal. Run: ai-box login");
    }
    {
        let project = Project::for_sign_in(names)?;
        let mut session = Session::new(engine, names, &project)?;
        let options = session.box_options()?;
        say("Open the link below on any computer, say yes, and paste the code here.");
        if session.run(options, "claude", &["setup-token".into()], None)? != 0 {
            return stop("Signing in didn't work. Try again: ai-box login");
        }
        drop(session);
        store::remove(&project.home)?;
    }
    eprint!("\nPaste the long token from above (starts with sk-ant-oat) and press Enter. It stays invisible: ");
    let _ = std::io::stderr().flush();
    let token = read_invisible()?;
    if !screen::is_token(&token) {
        return stop("That doesn't look like the token. Try again: ai-box login");
    }
    store_token(names, &token)?;
    say(format!("Signed in. The token works for a year and is stored in {}", names.token().display()));
    Ok(())
}

fn store_token(names: &Names, token: &str) -> Result<()> {
    fs::create_dir_all(&names.config).about(names.config.display())?;
    let new = names.config.join("token.new");
    fs::write(&new, format!("{token}\n")).and_then(|()| fs::rename(&new, names.token())).about("Can't store the token")
}

/// Signs in without a terminal, for a page. It prints the address to open as a line of JSON, reads
/// the code from its input, and stores the token itself: the page never gets that.
pub fn login_for_program(names: &Names, engine: &Engine) -> Result<()> {
    let project = Project::for_sign_in(names)?;
    let mut session = Session::new(engine, names, &project)?;
    let options = session.box_options()?;
    // Claude's program wants a terminal, so it gets one inside the box, wide enough for the address
    let show = "stty cols 1000 rows 50; exec claude setup-token";
    let mut command = engine.command(["run", "-i"]);
    command.args(options.0).args([&names.image, "script", "-qec", show, "/dev/null"]).env_remove(TOKEN);
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let (keys, mut shown) = (child.stdin.take(), child.stdout.take());

    let name = (engine.name.clone(), format!("{}-box", session.name));
    let end = move || Command::new(&name.0).args(["kill", &name.1]).stderr(Stdio::null()).output();
    let end_early = end.clone();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let all = Arc::clone(&seen);
    let reader = thread::spawn(move || {
        let (mut part, mut told) = ([0; 4096], false);
        while let Some(size) = shown.as_mut().and_then(|shown| shown.read(&mut part).ok()).filter(|size| *size > 0) {
            let mut all = all.lock().unwrap();
            all.extend(&part[..size]);
            if let Some(link) = screen::link(&all).filter(|_| !told) {
                println!("{}", json::object(&[("link", json::text(&link))]));
                told = true;
            }
            // Claude's program would wait for another try
            if screen::refused(&all) {
                let _ = end_early();
                break;
            }
        }
    });
    thread::spawn(move || {
        let mut code = String::new();
        let read = std::io::stdin().lock().read_line(&mut code).unwrap_or(0);
        let code = code.trim();
        if let Some(mut keys) = keys.filter(|_| read > 0 && screen::is_code(code)) {
            let _ = keys.write_all(code.as_bytes());
            // Enter on its own: together with the code it would count as pasted text
            thread::sleep(Duration::from_millis(500));
            let _ = keys.write_all(b"\r");
            // The box ends when nobody holds its input any more
            thread::sleep(Duration::from_secs(60));
        }
        // Nobody waits for the sign-in any more, or it hangs
        let _ = end();
    });
    let ended = session.watch(child);
    // First the box, because the reader waits for its end
    drop(session);
    let _ = reader.join();
    store::remove(&project.home)?;
    ended?;
    match screen::token(&seen.lock().unwrap()) {
        Some(token) => store_token(names, &token),
        None => stop("Claude didn't take that code. Open the page again for a new one."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;

    #[test]
    fn running_processes() {
        assert!(!still_running(""));
        assert!(!still_running("0"));
        assert!(!still_running("1"));
    }
    #[test]
    fn a_program_with_our_name_counts_as_running() {
        let mut other = Command::new("sleep").arg0("/x/ai-box/other").arg("60").spawn().unwrap();
        let mut ours = Command::new("sleep").arg0("/x/ai-box").arg("60").spawn().unwrap();
        // Until it has started, it still has the name of this test
        thread::sleep(Duration::from_millis(300));
        let (running, not) = (still_running(&ours.id().to_string()), still_running(&other.id().to_string()));
        for child in [&mut ours, &mut other] {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        assert!(running && !not);
    }
}
