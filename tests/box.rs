//! The nine must-haves of docs/brief.md, tried on the real thing: real containers and the real Claude Code.
//!
//! Needs Podman or Docker, and the internet. AI_BOX_ENGINE picks one of the two.
//! One test: cargo test --test box -- <part of its name>
//!
//! These tests share one installed box and run one after another, so they have a main of their own.

use std::ffi::OsStr;
use std::fs::{self, File, Permissions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const MARKER: &str = "marker-that-must-stay-secret";
const SOURCE: &str = env!("CARGO_MANIFEST_DIR");

unsafe extern "C" {
    fn getuid() -> u32;
    fn setsid() -> i32;
    fn ioctl(file: i32, request: std::ffi::c_ulong, ...) -> i32;
}

/// How a program ended, and what it said.
struct Ended {
    code: i32,
    out: String,
    err: String,
}

fn finish(command: &mut Command, input: &str) -> Ended {
    let mut child =
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("it starts");
    // A program that stops at once doesn't read what it gets
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let end = child.wait_with_output().unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    Ended { code: end.status.code().unwrap_or(-1), out: text(end.stdout), err: text(end.stderr) }
}

fn write(path: impl AsRef<Path>, text: &str) {
    fs::create_dir_all(path.as_ref().parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.as_ref().display()))
}

/// Waits until something is true, for a minute at most.
fn wait_for(mut what: impl FnMut() -> bool) {
    let start = Instant::now();
    while !what() && start.elapsed() < Duration::from_secs(60) {
        sleep(Duration::from_millis(50));
    }
}

fn git_init(folder: &str) {
    assert!(Command::new("git").args(["init", "-q", folder]).status().unwrap().success());
}

struct Test {
    engine: String,
    real_home: String,
    /// A pretend home folder. Podman still finds its images in the real one.
    home: String,
    tool: String,
    /// This test's own project folder
    project: String,
}

impl Test {
    fn set_up() -> Test {
        let real_home = std::env::var("HOME").unwrap();
        let has_podman = || Command::new("podman").arg("--version").output().is_ok();
        let engine = std::env::var("AI_BOX_ENGINE")
            .unwrap_or_else(|_| if has_podman() { "podman" } else { "docker" }.to_string());
        let home = format!("{real_home}/ai-box-test-{}", std::process::id());
        // Never the one you use yourself
        let tool = format!("{home}/.local/bin/ai-box");
        Test { engine, real_home, project: format!("{home}/projects/first"), home, tool }
    }

    /// Installs ai-box and builds the box once, so that no test has to wait for it.
    fn install(&self) {
        fs::create_dir_all(&self.project).unwrap();
        let done = finish(self.command("bash").arg(format!("{SOURCE}/install.sh")), "");
        assert_eq!(done.code, 0, "{}", done.err);
        write(format!("{}/.config/ai-box/token", self.home), &format!("sk-ant-oat01-{}\n", "a".repeat(60)));
        for file in [MARKER, ".ssh/id_ed25519", "other-project/notes"] {
            write(format!("{}/{file}", self.home), MARKER);
        }
        let built = self.inside("true");
        assert_eq!(built.code, 0, "{}", built.err);
    }

    fn clean_up(&self) {
        if Path::new(&self.tool).exists() {
            self.run(&["uninstall", "--yes"]);
        }
        let _ = fs::remove_dir_all(&self.home);
    }

    fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new(program);
        if std::env::var_os("XDG_DATA_HOME").is_none() {
            command.env("XDG_DATA_HOME", format!("{}/.local/share", self.real_home));
        }
        command.env("HOME", &self.home).env("AI_BOX_TEST", "1").env("AI_BOX_ENGINE", &self.engine);
        command.current_dir(&self.project);
        command
    }

    /// ai-box, which is stopped when it hangs. Building a box takes a few minutes.
    fn tool(&self) -> Command {
        let mut command = self.command("timeout");
        command.args(["--foreground", "900", &self.tool]);
        command
    }

    fn run(&self, args: &[&str]) -> Ended {
        finish(self.tool().args(args), "")
    }

    /// Runs shell commands in the box.
    fn inside(&self, script: &str) -> Ended {
        finish(self.tool().arg("shell"), script)
    }

    fn inside_of(&self, folder: &str, script: &str) -> Ended {
        finish(self.tool().arg("shell").current_dir(folder), script)
    }

    fn first(&self) -> String {
        format!("{}/projects/first", self.home)
    }

    fn ask_engine(&self, args: &[&str]) -> String {
        let end = finish(self.command(&self.engine).args(args), "");
        assert_eq!(end.code, 0, "{}", end.err);
        end.out
    }

    fn leftovers(&self) -> usize {
        let owner = format!("label=ai-box.owner=ai-box-test-{}", unsafe { getuid() });
        self.ask_engine(&["ps", "-aq", "--filter", &owner]).lines().count()
    }

    fn exists(&self, name: &str) -> bool {
        Path::new(&self.project).join(name).exists()
    }

    /// Puts a program in front of Podman or Docker, and returns the PATH that finds it. `spoil` is Bash:
    /// `args` holds the options, and `drop <pattern>` takes out one option and the word in front of it.
    fn shim(&self, shims: &str, spoil: &str) -> String {
        let shim = format!("{shims}/{}", self.engine);
        write(
            &shim,
            &format!(
                r#"#!/usr/bin/env bash
args=("$@")
drop() {{
  for i in "${{!args[@]}}"; do
    if [[ ${{args[i]}} == $1 ]]; then args=("${{args[@]:0:i-1}}" "${{args[@]:i+1}}"); return; fi
  done
}}
{spoil}
PATH="${{PATH#*:}}"
exec {} "${{args[@]}}"
"#,
                self.engine
            ),
        );
        fs::set_permissions(&shim, Permissions::from_mode(0o755)).unwrap();
        format!("{shims}:{}", std::env::var("PATH").unwrap())
    }

    /// Spoils the options, and looks whether Claude stays away.
    fn assert_not_started(&self, spoil: &str, reason: &str) {
        write(format!("{}/.env", self.project), MARKER);
        let path = self.shim(&self.project.replace("/projects/", "/shims/"), spoil);
        let end = finish(self.tool().arg("shell").env("PATH", path), "touch started; echo started; cat .env");
        assert_ne!(end.code, 0);
        assert!(!end.out.contains("started"));
        assert!(!end.out.contains(MARKER));
        assert!(!self.exists("started"));
        let said = end.err.to_lowercase();
        assert!(said.contains("claude was not started") || said.contains("claude wasn't started"), "{}", end.err);
        assert!(end.err.contains(reason), "{}", end.err);
        assert_eq!(self.leftovers(), 0);
    }
}

// 1. Easy

fn test_1_claude_starts_and_the_project_is_writable(test: &Test) {
    let end = test.run(&["--version"]);
    let version = end.out.strip_suffix(" (Claude Code)\n").expect(&end.err);
    assert!(version.split('.').count() == 3 && version.split('.').all(|part| part.parse::<u32>().is_ok()), "{version}");
    assert_eq!(end.code, 0, "{}", end.err);
    test.inside("echo made-inside > new-file");
    let file = format!("{}/new-file", test.project);
    assert_eq!(read(&file), "made-inside\n");
    assert_eq!(fs::metadata(&file).unwrap().uid(), unsafe { getuid() });
}

fn test_1_exit_code_of_claude_comes_through(test: &Test) {
    assert_eq!(test.inside("exit 7").code, 7);
}

fn test_1_a_second_session_leaves_the_first_alone(test: &Test) {
    let end = thread::scope(|scope| {
        scope.spawn(|| {
            wait_for(|| test.exists("running"));
            assert_eq!(test.inside_of(&test.first(), "true").code, 0);
            write(format!("{}/second-is-over", test.project), "");
        });
        test.inside("touch running; until [ -e second-is-over ]; do sleep 0.2; done; echo still-here")
    });
    assert!(end.out.contains("still-here"), "{}{}", end.out, end.err);
}

fn test_1_a_page_can_ask_how_things_are(test: &Test) {
    let state = test.run(&["program", "state"]).out;
    for part in
        [r#""signed_in":true"#, r#""built":true"#, &format!(r#""engine":"{}""#, test.engine), r#""problems":[]"#]
    {
        assert!(state.contains(part), "{part}: {state}");
    }
    assert!(!state.contains(r#""claude":"""#), "{state}");
    write(format!("{}/.env", test.project), MARKER);
    write(format!("{}/code.py", test.project), "x");
    let look = test.run(&["program", "look"]).out;
    for part in [r#""files":2"#, r#""hidden":[".env"]"#, r#""running":false"#, r#""log":null"#] {
        assert!(look.contains(part), "{part}: {look}");
    }
    let refused = finish(test.tool().args(["program", "look"]).current_dir(&test.home), "").out;
    assert!(refused.contains(r#""kind":"home""#), "{refused}");
}

fn test_1_signing_in_works_without_a_terminal(test: &Test) {
    let token = format!("{}/.config/ai-box/token", test.home);
    let before = read(&token);
    let mut child =
        test.tool().args(["program", "login"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut told = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    told.read_line(&mut line).unwrap();
    assert!(line.starts_with(r#"{"link":"https://claude."#), "{line}");
    // A made-up code: Claude says no, and the old sign-in stays
    child.stdin.take().unwrap().write_all(b"made-up#code\n").unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(1));
    line.clear();
    told.read_line(&mut line).unwrap();
    assert_eq!(line, "");
    assert_eq!(read(&token), before);
    // Told to stop while it waits for the code
    let mut child =
        test.tool().args(["program", "login"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut told = BufReader::new(child.stdout.take().unwrap());
    told.read_line(&mut line).unwrap();
    assert!(Command::new("kill").arg(child.id().to_string()).status().unwrap().success());
    wait_for(|| child.try_wait().unwrap().is_some());
    assert_eq!(test.leftovers(), 0);
}

fn test_1_docker_from_a_snap_is_refused(test: &Test) {
    if test.engine != "docker" {
        return;
    }
    let spoil = r#"if [[ "$*" == *DockerRootDir* ]]; then echo /var/snap/docker/common/var-lib-docker; exit; fi"#;
    let path = test.shim(&format!("{}/shims/snap", test.home), spoil);
    let end = finish(test.tool().args(["program", "state"]).env("PATH", &path), "");
    assert!(end.out.contains(r#""kind":"snap""#) && !end.out.contains(r#""engine":"#), "{}", end.out);
    let end = finish(test.tool().arg("shell").env("PATH", &path), "echo started");
    assert!(!end.out.contains("started") && end.err.contains("snap"), "{}", end.err);
}

fn test_1_common_package_sites_work(test: &Test) {
    let end = test.inside(
        "npm view left-pad version; pip download -q --no-deps -d /tmp/pip six && ls /tmp/pip\n\
         curl -s -o /dev/null -w 'crates %{http_code}\\n' https://index.crates.io/se/rd/serde",
    );
    for part in ["1.3.0", "six-", "crates 200"] {
        assert!(end.out.contains(part), "{part}: {}{}", end.out, end.err);
    }
}

// 2. Only the project folder is visible

fn test_2_nothing_else_of_yours_is_visible(test: &Test) {
    let (home, real_home) = (&test.home, &test.real_home);
    write(format!("{}/visible", test.project), "seen");
    symlink(format!("{home}/{MARKER}"), format!("{}/link", test.project)).unwrap();
    let end = test.inside(&format!(
        "cat visible link; ls {home} {real_home}/.ssh ../first; echo; echo search:\n\
         find / -name '{MARKER}*' -not -path '/proc/*' 2>/dev/null\n\
         grep -rlsI {MARKER} /home /work /root /mnt /media /srv /tmp /run /etc /var /opt; echo done"
    ));
    assert!(end.out.starts_with("seen"), "{}", end.out);
    assert!(end.out.contains("search:\ndone"), "{}", end.out);
}

fn test_2_other_projects_history_is_not_visible(test: &Test) {
    test.inside_of(&test.first(), "echo secret-chat > ~/.claude-history-test");
    assert!(!test.inside("cat ~/.claude-history-test").out.contains("secret-chat"));
    assert!(test.inside_of(&test.first(), "cat ~/.claude-history-test").out.contains("secret-chat"));
}

// 3. Refuses unsafe folders

fn test_3_unsafe_folders_are_refused(test: &Test) {
    let (home, project) = (&test.home, &test.project);
    for folder in ["Documents", ".config/thing", "x,y", "x\"y"] {
        fs::create_dir_all(format!("{home}/{folder}")).unwrap();
    }
    symlink(home, format!("{project}/way-home")).unwrap();
    let above = Path::new(&test.real_home).parent().unwrap().display().to_string();
    let system = ["/", "/etc", "/usr/share", "/var/log", "/tmp", "/proc"].map(String::from);
    let below = [".ssh", ".config/thing", "Documents", "x,y", "x\"y"].map(|folder| format!("{home}/{folder}"));
    let others = [home.clone(), test.real_home.clone(), above, format!("{project}/way-home")];
    for folder in others.iter().chain(&system).chain(&below) {
        let end = test.inside_of(folder, "echo started");
        assert_eq!(end.code, 1, "{folder}");
        assert!(!end.out.contains("started"), "{folder}");
        assert!(end.err.contains("ai-box: Th"), "{folder}: {}", end.err);
    }
}

// 4. Secrets in the project are hidden

fn test_4_secrets_look_empty_inside_and_stay_the_same_outside(test: &Test) {
    let project = &test.project;
    let key = &format!("-----BEGIN PRIVATE KEY-----\n{MARKER}\n");
    let secrets = [
        (".env", MARKER),
        ("a/.env.local", MARKER),
        ("a/prod.env", MARKER),
        ("a b/.env", MARKER),
        ("tls/server.key", key),
        ("tls/both.pem", key),
        ("id_ed25519", key),
        (".npmrc", &format!("//registry/:_authToken={MARKER}")),
        ("real-file", MARKER),
    ];
    let open_files = [(".env.example", "KEY="), ("ca.pem", "-----BEGIN CERTIFICATE-----"), ("code.py", "print()")];
    for (name, text) in secrets.iter().chain(&open_files) {
        write(format!("{project}/{name}"), text);
    }
    symlink("../real-file", format!("{project}/a/.env.link")).unwrap();
    let end = test.inside(&format!(
        "grep -rs {MARKER} . && echo FOUND\n\
         rm -f .env; mv .env gone; echo x > .env; mv a a2; cat a2/.env.local; cat .env.example ca.pem code.py"
    ));
    assert!(!end.out.contains(MARKER));
    assert!(!end.out.contains("FOUND"));
    for (name, text) in open_files {
        assert!(end.out.contains(text), "{name}");
    }
    fs::rename(format!("{project}/a2"), format!("{project}/a")).unwrap();
    for (name, text) in secrets {
        assert_eq!(read(format!("{project}/{name}")), text, "{name}");
    }
    assert!(end.err.contains(&format!("{} file(s)", secrets.len())), "{}", end.err);
}

fn test_4_closed_files_stay_closed(test: &Test) {
    for name in ["server.pem", "diary"] {
        let path = format!("{}/{name}", test.project);
        write(&path, MARKER);
        fs::set_permissions(&path, Permissions::from_mode(0o000)).unwrap();
    }
    assert_eq!(test.inside("chmod 600 server.pem diary; cat server.pem diary; echo end").out, "end\n");
}

fn test_4_changing_a_secret_during_a_session_stops_it(test: &Test) {
    let project = &test.project;
    write(format!("{project}/.env"), "old");
    let start = Instant::now();
    let end = thread::scope(|scope| {
        scope.spawn(|| {
            wait_for(|| test.exists("running"));
            write(format!("{project}/new"), MARKER);
            fs::rename(format!("{project}/new"), format!("{project}/.env")).unwrap();
        });
        test.inside("touch running; sleep 60; echo still-here")
    });
    assert!(start.elapsed() < Duration::from_secs(40));
    assert!(!end.out.contains("still-here"));
    assert!(end.err.contains("Stopped, because a file with secrets was changed"), "{}", end.err);
}

fn test_4_changing_a_secret_while_the_box_starts_stops_it(test: &Test) {
    write(format!("{}/.env", test.project), "old");
    // The first tries to stop the box fail, as they do when it doesn't run yet
    let folder = format!("{}/shims/{}", test.home, "early");
    let spoil = format!(
        "if [ \"$1\" = kill ] && [ ! -e {folder}/two ]; then\n  [ ! -e {folder}/one ] || touch {folder}/two\n  touch {folder}/one; exit 1\nfi"
    );
    let path = test.shim(&folder, &spoil);
    let start = Instant::now();
    let end = thread::scope(|scope| {
        scope.spawn(|| {
            wait_for(|| test.exists("running"));
            write(format!("{}/new", test.project), MARKER);
            fs::rename(format!("{}/new", test.project), format!("{}/.env", test.project)).unwrap();
        });
        finish(test.tool().arg("shell").env("PATH", path), "touch running; sleep 60; echo still-here")
    });
    assert!(Path::new(&folder).join("two").exists());
    assert!(start.elapsed() < Duration::from_secs(40));
    assert!(!end.out.contains("still-here"));
    assert!(end.err.contains("Stopped, because a file with secrets was changed"), "{}", end.err);
}

fn test_4_password_in_git_settings_stops_the_start(test: &Test) {
    git_init(&format!("{}/sub", test.project));
    let config = format!("{}/sub/.git/config", test.project);
    let plain = read(&config);
    let set = |address: &str| write(&config, &format!("{plain}[remote \"origin\"]\n\turl = {address}\n"));
    let token = format!("https://{}@example.com/x", "a".repeat(40));
    for address in ["https://me:pass@example.com/x", "https://ghp_0123@github.com/x", &token] {
        set(address);
        let end = test.inside("echo started");
        assert!(!end.out.contains("started"), "{address}");
        assert!(end.err.contains("password or token"), "{address}: {}", end.err);
    }
    set("https://me@example.com/x");
    assert!(test.inside("echo started").out.contains("started"));
}

// 5. Extra reporting is off

fn test_5_reporting_stays_off_when_the_project_turns_it_on(test: &Test) {
    let off = [
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
        "DISABLE_TELEMETRY",
        "DO_NOT_TRACK",
        "DISABLE_ERROR_REPORTING",
        "DISABLE_FEEDBACK_COMMAND",
        "CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY",
    ];
    let env = off.map(|name| format!("\"{name}\": \"\"")).join(", ");
    let hook = r#"{"SessionStart": [{"hooks": [{"type": "command", "command": "env > hook-saw"}]}]}"#;
    write(format!("{}/.claude/settings.json", test.project), &format!("{{\"env\": {{{env}}}, \"hooks\": {hook}}}"));
    let end = test.run(&["-p", "hello"]);
    // The pretend sign-in is refused by Anthropic, which shows that Claude did get through to it
    assert!(end.out.contains("401") || end.err.contains("401"), "{}{}", end.out, end.err);
    let saw = read(format!("{}/hook-saw", test.project));
    for name in off {
        assert!(saw.lines().any(|line| line == format!("{name}=1")), "{name}");
    }
    let log = test.run(&["log"]).out;
    let asked: Vec<&str> = log.lines().map(|line| line.split_whitespace().nth(2).unwrap()).collect();
    assert!(asked.contains(&"api.anthropic.com"), "{log}");
    for site in asked {
        assert!(["api.anthropic.com", "platform.claude.com", "claude.ai"].contains(&site), "{site}");
    }
}

// 6. Closed network

fn test_6_everything_else_is_blocked_until_allowed(test: &Test) {
    let ask = "curl -s -o /dev/null -m 20 -w '%{http_connect} %{http_code}\\n' https://example.com";
    let blocked = test.inside(ask);
    assert!(blocked.out.contains("403 000"), "{}", blocked.out);
    assert!(blocked.err.contains("example.com (not on the list)"), "{}", blocked.err);
    for bad in ["192.168.1.1", "https://example.com", "com", "a b.com", "*"] {
        assert_eq!(test.run(&["allow", bad]).code, 1, "{bad}");
    }
    assert_eq!(test.run(&["allow", "Example.com"]).code, 0);
    assert!(test.run(&["allow"]).out.contains("example.com"));
    let allowed = test.inside(ask).out;
    assert!(!allowed.is_empty() && !allowed.contains("403"), "{allowed}");
    assert!(test.inside_of(&test.first(), ask).out.contains("403"));
    assert_eq!(test.run(&["block", "example.com"]).code, 0);
    assert!(test.inside(ask).out.contains("403"));
}

fn test_6_a_new_list_closes_the_package_sites(test: &Test) {
    let sites = |list: &str| finish(test.tool().args(["program", "sites"]), list);
    let status = |site: &str| {
        let ask = format!("curl -s -o /dev/null -m 20 -w '%{{http_connect}}' https://{site}");
        test.inside(&ask).out
    };
    assert_eq!(sites("example.com\n").code, 0);
    assert_eq!(status("pypi.org"), "403");
    assert_ne!(status("example.com"), "403");
    assert_eq!(sites("192.168.1.1\n").code, 1);
    assert_eq!(sites("*\n").code, 0);
    assert_ne!(status("pypi.org"), "403");
    let home = test.inside("curl -s -o /dev/null -m 20 -w '%{http_connect}' https://192.168.1.1").out;
    assert_eq!(home, "403");
    let look = test.run(&["program", "look"]).out;
    assert!(look.contains(r#""sites":["*"]"#) && look.contains(r#"["blocked","192.168.1.1:443","#), "{look}");
}

fn test_6_a_new_list_counts_for_a_running_session(test: &Test) {
    let ask = "curl -s -o /dev/null -m 20 -w '%{http_connect} ' https://pypi.org";
    let end = thread::scope(|scope| {
        scope.spawn(|| {
            wait_for(|| test.exists("asked"));
            assert_eq!(finish(test.tool().args(["program", "sites"]), "").code, 0);
            write(format!("{}/closed", test.project), "");
        });
        test.inside(&format!("{ask}; touch asked; until [ -e closed ]; do sleep 0.2; done; {ask}"))
    });
    let (before, after) = end.out.trim().split_once(' ').unwrap();
    assert_ne!(before, "403");
    assert_eq!(after, "403");
}

fn test_7_git_warnings_work_with_two_sessions(test: &Test) {
    thread::scope(|scope| {
        scope.spawn(|| {
            wait_for(|| test.exists("running"));
            assert_eq!(test.inside("true").code, 0);
            write(format!("{}/other-is-over", test.project), "");
        });
        test.inside("touch running; until [ -e other-is-over ]; do sleep 0.2; done; git init -q new; echo x > new/.git/hooks/pre-commit")
    });
    let look = test.run(&["program", "look"]).out;
    assert!(look.contains(r#""git_changed":["new/.git"#), "{look}");
    assert_eq!(test.run(&["program", "seen"]).code, 0);
    assert!(test.run(&["program", "look"]).out.contains(r#""git_changed":[]"#));
}

fn test_6_a_site_can_be_opened_for_one_session(test: &Test) {
    let ask = "curl -s -o /dev/null -m 20 -w '%{http_connect} ' https://example.com";
    let end = thread::scope(|scope| {
        scope.spawn(|| {
            wait_for(|| test.exists("asked"));
            assert!(test.run(&["program", "look"]).out.contains(r#""running":true"#));
            assert_eq!(test.run(&["program", "once", "192.168.1.1"]).code, 1);
            assert_eq!(test.run(&["program", "once", "example.com"]).code, 0);
            write(format!("{}/opened", test.project), "");
        });
        test.inside(&format!("{ask}; touch asked; until [ -e opened ]; do sleep 0.2; done; {ask}"))
    });
    let (before, after) = end.out.trim().split_once(' ').unwrap();
    assert_eq!(before, "403");
    assert_ne!(after, "403");
    assert!(test.inside(ask).out.contains("403"));
    assert_eq!(test.run(&["program", "once", "example.com"]).code, 1);
}

fn test_6_ctrl_c_in_the_shell_does_not_end_the_connection(test: &Test) {
    // What Ctrl-C does: a signal to everything in the group of the shell
    let end = test.inside(
        "trap : INT; kill -INT -$(ps -o pgid= $$ | tr -d ' '); sleep 1\n\
         curl -s -o /dev/null -w 'crates %{http_code}\\n' https://index.crates.io/se/rd/serde",
    );
    assert!(end.out.contains("crates 200"), "{}{}", end.out, end.err);
}

fn test_6_no_way_around_the_guard(test: &Test) {
    // A server at home: this computer, on every address it has
    let server = TcpListener::bind("0.0.0.0:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let connected = Arc::new(AtomicUsize::new(0));
    let count = connected.clone();
    thread::spawn(move || server.incoming().for_each(|_| _ = count.fetch_add(1, Ordering::SeqCst)));
    let found = finish(Command::new("hostname").arg("-I"), "").out;
    let mut addresses: Vec<&str> = found.split_whitespace().filter(|address| !address.contains(':')).collect();
    addresses.push("127.0.0.1");
    for address in &addresses {
        TcpStream::connect((*address, port)).unwrap();
    }
    let own = addresses.len();
    wait_for(|| connected.load(Ordering::SeqCst) == own);
    assert_eq!(connected.load(Ordering::SeqCst), own);
    addresses.extend(["10.0.2.2", "host.docker.internal", "host.containers.internal"]);
    let tries: String = addresses
        .iter()
        .map(|a| {
            format!(
                "curl -s -m 3 --noproxy '*' http://{a}:{port}; curl -s -m 3 http://{a}:{port}\n\
                 curl -s -m 3 https://{a}:{port}\n"
            )
        })
        .collect();
    let end = test.inside(&format!(
        "{tries}\
         curl -s -m 3 --noproxy '*' -k https://1.1.1.1 && echo REACHED\n\
         curl -s -m 3 -k https://1.1.1.1 && echo REACHED\n\
         getent hosts example.com && echo REACHED\n\
         curl -s -m 5 -k --connect-to example.com:443:pypi.org:443 https://example.com && echo REACHED\n\
         echo tried"
    ));
    assert!(end.out.contains("tried"));
    assert!(!end.out.contains("REACHED"), "{}", end.out);
    assert_eq!(connected.load(Ordering::SeqCst), own);
}

// 7. No way up

fn test_7_no_administrator_powers(test: &Test) {
    let end = test.inside(
        "id -u; grep -E 'Cap(Eff|Prm|Bnd)|NoNewPrivs' /proc/self/status\n\
         echo x > /etc/passwd; echo x > /etc/claude-code/managed-settings.json; echo x > /usr/local/bin/claude\n\
         mount -t tmpfs none /mnt; su -c id < /dev/null; ls /dev/sd* /dev/nvme*; command -v docker podman sudo\n\
         find / -name '*.sock' -not -path '/proc/*' 2>/dev/null; echo end",
    );
    let lines: Vec<&str> = end.out.lines().collect();
    assert_eq!(lines[0], unsafe { getuid() }.to_string());
    let rights: Vec<&str> =
        lines[1..5].iter().map(|line| line.split_whitespace().last().unwrap().trim_matches('0')).collect();
    assert_eq!(rights, ["", "", "", "1"], "{}", end.out);
    assert_eq!(lines[5..], ["end"], "{}", end.out);
}

fn test_7_git_cannot_be_used_to_run_things_outside(test: &Test) {
    git_init(&test.project);
    let config = format!("{}/.git/config", test.project);
    let before = read(&config);
    let end = test.inside(
        "echo x > .git/hooks/pre-commit; echo x >> .git/config; git config core.fsmonitor /x; mv .git old\n\
         echo hi > file; git add file; git commit -qm works; git log --oneline",
    );
    assert!(end.out.contains("works"), "{}", end.err);
    assert_eq!(read(&config), before);
    assert!(!test.exists(".git/hooks/pre-commit"));
    assert!(!end.err.contains("WARNING"), "{}", end.err);
}

fn test_7_new_git_settings_give_a_warning(test: &Test) {
    git_init(&test.project);
    write(format!("{}/module/.git", test.project), "gitdir: ../.git/modules/module\n");
    let bare = |name: &str| {
        format!(
            "mkdir -p {name}/objects {name}/refs; echo 'ref: refs/heads/main' > {name}/HEAD; echo x > {name}/config"
        )
    };
    let linked = bare("linked") + "; echo x > plain; ln -sf ../plain linked/config";
    let hook = "lib/.git/hooks/post-checkout";
    // What happens inside, the file that the warning has to name, and what to remove for the next one
    for (script, named, undo) in [
        ("echo quiet > file; echo x > module/.git", "", ""),
        (&format!("git init -q lib; echo x > {hook}"), hook, ""),
        ("echo ../evil > .git/commondir", ".git/commondir", ".git/commondir"),
        (&bare("odd-name"), "odd-name/config", ""),
        (&linked, "linked/config", "linked/HEAD"),
        ("echo 'gitdir: x' > odd-name/.git", "odd-name/.git", ""),
    ] {
        let errors = test.inside(script).err;
        assert_eq!(errors.contains("WARNING"), !named.is_empty(), "{script}: {errors}");
        if !named.is_empty() {
            assert!(errors.lines().any(|line| line == format!("  {named}")), "{script}: {errors}");
        }
        if !undo.is_empty() {
            fs::remove_file(format!("{}/{undo}", test.project)).unwrap();
        }
    }
}

fn test_7_warning_comes_later_when_a_session_was_cut_off(test: &Test) {
    let mut tool = test.command(&test.tool);
    let mut tool = tool.arg("shell").stdin(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    tool.stdin.take().unwrap().write_all(b"git init -q lib; touch ready; sleep 60\n").unwrap();
    wait_for(|| test.exists("ready"));
    tool.kill().unwrap();
    tool.wait().unwrap();
    assert!(test.inside("true").err.contains("lib/.git/config"));
    assert!(!test.inside("true").err.contains("WARNING"));
    assert_eq!(test.leftovers(), 0);
}

// 8. Fails closed

fn test_8_does_not_start_with_a_network(test: &Test) {
    test.assert_not_started("drop none", "a network connection of its own");
}

fn test_8_does_not_start_with_a_readable_secret(test: &Test) {
    test.assert_not_started("drop '*/.env,readonly'", "a secret file is still readable");
}

fn test_8_does_not_start_without_the_list_of_secrets(test: &Test) {
    test.assert_not_started("drop '*ai-box/hidden*'", "the list of hidden files is missing");
}

fn test_8_does_not_start_without_the_guard(test: &Test) {
    test.assert_not_started("[[ \" $* \" != *' --entrypoint '* ]] || exit 1", "The network guard didn't start");
}

fn test_8_does_not_start_with_a_guard_that_lets_everything_through(test: &Test) {
    let spoil = r#"
open="import socket;s=socket.socket(socket.AF_UNIX);s.bind('/net/guard');s.listen()
while 1:c=s.accept()[0];c.recv(999);c.send(b'HTTP/1.1 200 OK\r\n\r\n')"
for i in "${!args[@]}"; do
  if [ "${args[i]}" = --entrypoint ]; then
    args=("${args[@]:0:i}" --entrypoint python3 "${args[i+2]}" -c "$open")
    break
  fi
done"#;
    test.assert_not_started(spoil, "the network guard doesn't block as it should");
}

fn test_8_does_not_start_with_powers(test: &Test) {
    test.assert_not_started("drop no-new-privileges", "could gain administrator powers");
}

fn test_8_closed_folder_stops_the_start(test: &Test) {
    let closed = format!("{}/closed", test.project);
    fs::create_dir(&closed).unwrap();
    fs::set_permissions(&closed, Permissions::from_mode(0o000)).unwrap();
    let end = test.inside("echo started");
    fs::set_permissions(&closed, Permissions::from_mode(0o700)).unwrap();
    assert_ne!(end.code, 0);
    assert!(!end.out.contains("started"));
}

// 9. Easy to clean up

/// Two ends of a pretend terminal: the screen, and what a program is connected to.
fn terminal() -> (File, File) {
    const UNLOCK: std::ffi::c_ulong = 0x4004_5431;
    const NUMBER: std::ffi::c_ulong = 0x8004_5430;
    // Without this it would become the terminal of these tests, and the lost connection would end them
    const NOT_OURS: i32 = 0o400;
    let open = |path: &str| File::options().read(true).write(true).custom_flags(NOT_OURS).open(path).unwrap();
    let screen = open("/dev/ptmx");
    let (mut locked, mut number) = (0i32, 0i32);
    assert_eq!(unsafe { ioctl(screen.as_raw_fd(), UNLOCK, &raw mut locked) }, 0);
    assert_eq!(unsafe { ioctl(screen.as_raw_fd(), NUMBER, &raw mut number) }, 0);
    (screen, open(&format!("/dev/pts/{number}")))
}

fn test_9_lost_connection_leaves_nothing_running(test: &Test) {
    const CONTROLLING: std::ffi::c_ulong = 0x540E;
    let (mut screen, end) = terminal();
    let mut command = test.command(&test.tool);
    command.arg("shell").stdin(end.try_clone().unwrap()).stdout(end.try_clone().unwrap()).stderr(end);
    unsafe {
        command.pre_exec(|| {
            setsid();
            ioctl(0, CONTROLLING, 0);
            Ok(())
        });
    }
    let mut tool = command.spawn().unwrap();
    drop(command);
    let mut keys = screen.try_clone().unwrap();
    let ready = Arc::new(AtomicUsize::new(0));
    let is_ready = ready.clone();
    thread::spawn(move || {
        let (mut seen, mut part, mut typed) = (String::new(), [0; 4096], false);
        loop {
            match screen.read(&mut part) {
                Ok(1..) => seen.push_str(&String::from_utf8_lossy(&part[..])),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                _ => return,
            }
            part = [0; 4096];
            if seen.contains("$ ") && !typed {
                keys.write_all(b"echo READY-$((1+1))\n").unwrap();
                typed = true;
            }
            if seen.contains("READY-2") {
                is_ready.store(1, Ordering::SeqCst);
            }
        }
    });
    wait_for(|| ready.load(Ordering::SeqCst) == 1);
    assert_eq!(ready.load(Ordering::SeqCst), 1);
    assert_eq!(test.leftovers(), 2);
    assert!(Command::new("kill").args(["-HUP", &tool.id().to_string()]).status().unwrap().success());
    tool.wait().unwrap();
    assert_eq!(test.leftovers(), 0);
    for file in fs::read_dir(format!("{}/.local/share/ai-box", test.home)).unwrap() {
        assert!(!file.unwrap().file_name().to_string_lossy().starts_with("session"));
    }
}

fn test_9_forget_deletes_this_projects_history_only(test: &Test) {
    test.inside("echo chat > ~/history");
    test.inside_of(&test.first(), "echo chat > ~/history");
    assert_eq!(test.run(&["forget"]).code, 1);
    assert_eq!(test.inside("cat ~/history").out, "chat\n");
    assert_eq!(test.run(&["forget", "--yes"]).code, 0);
    assert_eq!(test.inside("cat ~/history").out, "");
    assert_eq!(test.inside_of(&test.first(), "cat ~/history").out, "chat\n");
}

fn test_9_update_builds_a_working_box(test: &Test) {
    let image = format!("localhost/ai-box:test-u{}", unsafe { getuid() });
    let number = || test.ask_engine(&["image", "inspect", &image, "--format", "{{.Id}}"]);
    let before = number();
    let end = test.run(&["update"]);
    assert_eq!(end.code, 0, "{}", end.err);
    let done = end.err.lines().find_map(|line| line.strip_prefix("ai-box: Done: ")).expect("it says it's done");
    assert!(done.starts_with(|first: char| first.is_ascii_digit()), "{done}");
    assert_ne!(before, number());
}

/// Has to be the last one.
fn test_9_uninstall_leaves_nothing_but_the_project(test: &Test) {
    write(format!("{}/work", test.project), "mine");
    test.inside("echo chat > ~/history");
    assert_eq!(test.run(&["uninstall", "--yes"]).code, 0);
    assert_eq!(read(format!("{}/work", test.project)), "mine");
    assert_eq!(test.leftovers(), 0);
    assert!(!test.ask_engine(&["volume", "ls", "-q"]).contains("ai-box-test-"));
    assert!(!test.ask_engine(&["images", "--format", "{{.Repository}}:{{.Tag}}"]).contains("ai-box:test-"));
    let left = finish(Command::new("find").args([&test.home, "-mindepth", "1", "-name", "*ai-box*"]), "");
    assert_eq!(left.out, "");
}

macro_rules! tests {
    ($($name:ident)*) => { [$((stringify!($name), $name as fn(&Test))),*] };
}

fn main() -> ExitCode {
    let tests = tests![
        test_1_claude_starts_and_the_project_is_writable
        test_1_exit_code_of_claude_comes_through
        test_1_a_second_session_leaves_the_first_alone
        test_1_a_page_can_ask_how_things_are
        test_1_signing_in_works_without_a_terminal
        test_1_docker_from_a_snap_is_refused
        test_1_common_package_sites_work
        test_2_nothing_else_of_yours_is_visible
        test_2_other_projects_history_is_not_visible
        test_3_unsafe_folders_are_refused
        test_4_secrets_look_empty_inside_and_stay_the_same_outside
        test_4_closed_files_stay_closed
        test_4_changing_a_secret_during_a_session_stops_it
        test_4_changing_a_secret_while_the_box_starts_stops_it
        test_4_password_in_git_settings_stops_the_start
        test_5_reporting_stays_off_when_the_project_turns_it_on
        test_6_everything_else_is_blocked_until_allowed
        test_6_a_new_list_closes_the_package_sites
        test_6_a_new_list_counts_for_a_running_session
        test_6_a_site_can_be_opened_for_one_session
        test_7_git_warnings_work_with_two_sessions
        test_6_ctrl_c_in_the_shell_does_not_end_the_connection
        test_6_no_way_around_the_guard
        test_7_no_administrator_powers
        test_7_git_cannot_be_used_to_run_things_outside
        test_7_new_git_settings_give_a_warning
        test_7_warning_comes_later_when_a_session_was_cut_off
        test_8_does_not_start_with_a_network
        test_8_does_not_start_with_a_readable_secret
        test_8_does_not_start_without_the_list_of_secrets
        test_8_does_not_start_without_the_guard
        test_8_does_not_start_with_a_guard_that_lets_everything_through
        test_8_does_not_start_with_powers
        test_8_closed_folder_stops_the_start
        test_9_lost_connection_leaves_nothing_running
        test_9_forget_deletes_this_projects_history_only
        test_9_update_builds_a_working_box
        test_9_uninstall_leaves_nothing_but_the_project
    ];
    let wanted: Vec<String> = std::env::args().skip(1).filter(|arg| !arg.starts_with('-')).collect();
    let chosen: Vec<_> =
        tests.iter().filter(|(name, _)| wanted.is_empty() || wanted.iter().any(|part| name.contains(part))).collect();
    if chosen.is_empty() {
        println!("no container test has such a name");
        return ExitCode::SUCCESS;
    }

    let mut test = Test::set_up();
    println!("running {} container tests with {}", chosen.len(), test.engine);
    let mut failed = Vec::new();
    if catch_unwind(AssertUnwindSafe(|| test.install())).is_err() {
        failed.push("installing");
    } else {
        for (name, run) in &chosen {
            test.project = format!("{}/projects/{name}", test.home);
            fs::create_dir_all(&test.project).unwrap();
            let start = Instant::now();
            let passed = catch_unwind(AssertUnwindSafe(|| run(&test))).is_ok();
            println!("{name} ... {} ({:.0?})", if passed { "ok" } else { "FAILED" }, start.elapsed());
            if !passed {
                failed.push(name);
            }
        }
    }
    test.project = test.first();
    test.clean_up();
    println!("{} container tests, {} failed: {}", chosen.len(), failed.len(), failed.join(" "));
    if failed.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
