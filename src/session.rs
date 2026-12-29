//! One session: the guard in one container, Claude in the other, and cleaning up after both.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{IsTerminal, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::engine::{Engine, TempFolder};
use crate::folder::{Project, check_mount};
use crate::names::Names;
use crate::walk::{show, walk};
use crate::{About, Result, engine, entry, git, say, secrets, sites, stop, sys};

const TOKEN: &str = "CLAUDE_CODE_OAUTH_TOKEN";
const PROXY: &str = "http://127.0.0.1:3128";
/// Where the program is inside the box
const PROGRAM: &str = "/usr/local/lib/claude-box/claude-box";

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
    }
}

/// Whether this process is a claude-box that is still working.
fn still_running(pid: &str) -> bool {
    let pid = pid.trim();
    !pid.is_empty()
        && fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|line| line.windows(10).any(|part| part == b"claude-box"))
}

/// Removes what an earlier session left when it was cut off, for example by a power cut.
fn remove_leftovers(engine: &Engine, names: &Names) {
    let owner = format!("label=claude-box.owner={}", names.prefix);
    for id in engine.ask(["ps", "-aq", "--filter", &owner]).unwrap_or_default().lines() {
        let label = r#"{{index .Config.Labels "claude-box.pid"}}"#;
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
}

impl<'a> Session<'a> {
    fn new(engine: &'a Engine, names: &'a Names, project: &'a Project) -> Result<Session<'a>> {
        sys::catch_signals();
        for folder in [&project.data, &project.config] {
            fs::create_dir_all(folder).about(folder.display())?;
        }
        engine.need_image(names)?;
        remove_leftovers(engine, names);
        let folder = TempFolder::new(names, "session")?;
        fs::write(folder.path.join("pid"), std::process::id().to_string()).about("Can't store the session")?;
        let random = folder.path.extension().unwrap_or_default().to_string_lossy().into_owned();
        let session = Session {
            engine,
            names,
            project,
            folder,
            name: format!("{}-{random}", names.prefix),
            hidden: BTreeSet::new(),
            hidden_numbers: Vec::new(),
        };
        session.start_guard()?;
        Ok(session)
    }

    /// Options for every container: no administrator rights, and no way to get them.
    fn options(&self) -> Options {
        let mut options = Options::default();
        options.add(["--rm", "--pull", "never", "--stop-timeout", "1", "--cap-drop", "ALL"]);
        options.add(["--security-opt", "no-new-privileges"]);
        // SELinux would stop the box from reading the project. The other walls stay up.
        options.add(["--security-opt", "label=disable"]);
        options.add(["--user".to_string(), format!("{}:{}", self.names.user, sys::group())]);
        options.add(["--label".to_string(), format!("claude-box.owner={}", self.names.prefix)]);
        options.add(["--label".to_string(), format!("claude-box.pid={}", std::process::id())]);
        if self.engine.is_podman() {
            options.add(["--userns=keep-id", "--http-proxy=false"]);
        } else {
            options.add(["--pids-limit", "8192"]);
        }
        options
    }

    fn start_guard(&self) -> Result<()> {
        let folder = &self.folder.path;
        for name in ["net", "log", "rules"] {
            fs::create_dir(folder.join(name)).about(name)?;
        }
        fs::write(folder.join("rules/always"), sites::ALWAYS).about("Can't store the list of sites")?;

        let mut options = self.options();
        options.add(["-d", "--read-only", "--name", &format!("{}-guard", self.name)]);
        options.mount(&folder.join("net"), Path::new("/net"), false)?;
        options.mount(&folder.join("log"), Path::new("/log"), false)?;
        options.mount(&folder.join("rules"), Path::new("/rules"), true)?;
        options.mount(&self.project.config, Path::new("/project-rules"), true)?;
        options.add(["--entrypoint", PROGRAM, &self.names.image]);
        options.add(["guard", "/net/guard", "/log/log", "/rules/always", "/project-rules/allowed-sites"]);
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
        options.add(["--network", "none", "--hostname", "claude-box", "--name", &format!("{}-box", self.name)]);
        options.add(["--mount".to_string(), format!("type=volume,src={},dst=/home/claude", project.volume)]);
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
            options.set(&format!("GIT_{who}_NAME"), "claude-box");
            options.set(&format!("GIT_{who}_EMAIL"), "claude-box@localhost");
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
                    "git's hooks or settings are links in {}. claude-box can't protect that. \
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
        let mut child = command.spawn().about(&self.engine.name)?;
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
                    return stop("the new one. To go on where you were: claude-box --continue");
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
        say("To let this project reach a site: claude-box allow <site>");
    }
    // After a lost connection nobody would see the warning, so it is kept for the next start
    sys::check_signals()?;
    git::report(project);
    git::forget_saved(project);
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

/// Whether this can be a long-lived token from `claude setup-token`.
fn is_token(text: &str) -> bool {
    text.strip_prefix("sk-ant-oat")
        .is_some_and(|rest| rest.len() >= 20 && rest.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c)))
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
        return stop("Signing in needs a terminal. Run: claude-box login");
    }
    {
        let project = Project::for_sign_in(names)?;
        let mut session = Session::new(engine, names, &project)?;
        let options = session.box_options()?;
        say("Open the link below on any computer, say yes, and paste the code here.");
        if session.run(options, "claude", &["setup-token".into()], None)? != 0 {
            return stop("Signing in didn't work. Try again: claude-box login");
        }
        drop(session);
        engine.ask(["volume", "rm", &project.volume]);
    }
    eprint!("\nPaste the long token from above (starts with sk-ant-oat) and press Enter. It stays invisible: ");
    let _ = std::io::stderr().flush();
    let token = read_invisible()?;
    if !is_token(&token) {
        return stop("That doesn't look like the token. Try again: claude-box login");
    }
    fs::create_dir_all(&names.config).about(names.config.display())?;
    let new = names.config.join("token.new");
    fs::write(&new, format!("{token}\n"))
        .and_then(|()| fs::rename(&new, names.token()))
        .about("Can't store the token")?;
    say(format!("Signed in. The token works for a year and is stored in {}", names.token().display()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        assert!(is_token(&format!("sk-ant-oat01-{}", "aB3_-".repeat(10))));
        for text in [
            "",
            "sk-ant-oat01-short",
            "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "sk-ant-oat01-aaaaaaaaaaaaaaaaaaa$a",
        ] {
            assert!(!is_token(text), "{text}");
        }
    }

    #[test]
    fn running_processes() {
        assert!(!still_running(""));
        assert!(!still_running("0"));
        assert!(!still_running("1"));
        // The test program's name starts with claude_box, but its folder is claude-box
        let line = fs::read(format!("/proc/{}/cmdline", std::process::id())).unwrap();
        let here = line.windows(10).any(|part| part == b"claude-box");
        assert_eq!(still_running(&std::process::id().to_string()), here);
    }
}
