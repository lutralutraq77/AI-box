//! The first thing that runs inside the box. It checks that the box is really closed, and only then
//! starts Claude.

use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use crate::guard::SELF_TEST;
use crate::{About, Result, Stop, stop, sys};

/// Where the outside puts things for the inside
pub const FOLDER: &str = "/run/ai-box";
const ADDRESS: &str = "127.0.0.1:3128";
const NOT_CLOSED: u8 = 97;

fn guard_socket() -> PathBuf {
    Path::new(FOLDER).join("net/guard")
}

/// Whether Linux knows a way out, in the words of /proc/net/route and /proc/net/ipv6_route.
fn has_way_out(route: &str, route6: &str) -> bool {
    route.lines().skip(1).any(|line| !line.trim().is_empty())
        || route6.lines().any(|line| line.split_whitespace().last().is_some_and(|card| card != "lo"))
}

/// What is wrong with this program's rights, in the words of /proc/self/status.
fn rights_problem(user: u32, status: &str) -> Option<&'static str> {
    let value = |name: &str| {
        status.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':')).map(str::trim).unwrap_or("?")
    };
    if user == 0 {
        return Some("the box would run as administrator.");
    }
    if ["CapPrm", "CapEff", "CapBnd"].iter().any(|name| value(name).chars().any(|digit| digit != '0')) {
        return Some("the box has administrator powers.");
    }
    if value("NoNewPrivs") != "1" {
        return Some("programs in the box could gain administrator powers.");
    }
    None
}

/// Every file with secrets has to look empty.
fn hidden_problem(list: &[u8]) -> Option<String> {
    list.split(|byte| *byte == 0).filter(|name| !name.is_empty()).find_map(|name| {
        let path = Path::new(OsStr::from_bytes(name));
        match fs::symlink_metadata(path) {
            Ok(data) if data.is_file() && data.len() == 0 => None,
            Ok(_) => Some(format!("a secret file is still readable: {}", path.display())),
            Err(_) => Some(format!("a hidden file is not where it should be: {}", path.display())),
        }
    })
}

/// What the box can write without a limit, in the words of /proc/self/mountinfo and with the number of the
/// disk that each folder is on.
fn space_problem(mounts: &str, project: u64, others: &[u64]) -> Option<&'static str> {
    let root = mounts.lines().rfind(|line| line.split(' ').nth(4) == Some("/"));
    if !root.and_then(|line| line.split(' ').nth(5)).is_some_and(|how| how.split(',').any(|word| word == "ro")) {
        return Some("the box could write on the server's own disk.");
    }
    if others.iter().any(|disk| *disk != project) {
        return Some("a folder in the box is not in the space of AI Box.");
    }
    None
}

/// Whether Linux keeps a limit, in the words of a file in /sys/fs/cgroup.
fn is_limit(shown: &str) -> bool {
    shown.trim().parse::<u64>().is_ok()
}

/// Asks the guard for a site that nobody may reach.
fn guard_says_no() -> io::Result<bool> {
    let mut connection = TcpStream::connect(ADDRESS)?;
    connection.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(connection, "CONNECT {SELF_TEST}:443 HTTP/1.1\r\n\r\n")?;
    let mut answer = String::new();
    BufReader::new(connection).read_line(&mut answer)?;
    if answer.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(answer.starts_with("HTTP/1.1 403 "))
}

fn check() -> Result<()> {
    let read = |path: &str| fs::read_to_string(path).about(path);
    // Without IPv6 in Linux, the second file isn't there
    let route6 = if Path::new("/proc/net/ipv6_route").exists() { read("/proc/net/ipv6_route")? } else { String::new() };
    if has_way_out(&read("/proc/net/route")?, &route6) {
        return stop("the box has a network connection of its own.");
    }
    if let Some(problem) = rights_problem(sys::user(), &read("/proc/self/status")?) {
        return stop(problem);
    }
    let disk = |path: &Path| fs::metadata(path).map(|data| data.dev()).about(path.display());
    let others = ["/home/claude", "/tmp", "/var/tmp"].map(|path| disk(Path::new(path)));
    let others = others.into_iter().collect::<Result<Vec<_>>>()?;
    if let Some(problem) = space_problem(&read("/proc/self/mountinfo")?, disk(Path::new("."))?, &others) {
        return stop(problem);
    }
    for name in ["memory.max", "pids.max"] {
        if !is_limit(&read(&format!("/sys/fs/cgroup/{name}"))?) {
            return stop("the box has no limit on memory or processes.");
        }
    }
    let list = fs::read(Path::new(FOLDER).join("hidden")).about("the list of hidden files is missing")?;
    if let Some(problem) = hidden_problem(&list) {
        return stop(problem);
    }
    if !guard_socket().exists() {
        return stop("the network guard isn't running.");
    }
    // The guard listens on a socket file. Programs expect an address, so pass one on to the other.
    // In a group of its own, because Ctrl-C in a shell reaches everything in the shell's group.
    Command::new(std::env::current_exe()?).arg("forward").stdin(Stdio::null()).process_group(0).spawn()?;
    for _ in 0..100 {
        match guard_says_no() {
            Ok(true) => return Ok(()),
            Ok(false) => break,
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
    stop("the network guard doesn't block as it should.")
}

/// `entry <program> <argument>...`
pub fn main(args: &[OsString]) -> Result<u8> {
    let [program, args @ ..] = args else { return stop("entry needs a program to start.") };
    check().map_err(|problem| Stop {
        code: NOT_CLOSED,
        text: format!("{}\nai-box: Claude was not started.", problem.text),
    })?;
    // The sign-in comes from outside, so skip Claude's own first-time questions
    let settings = Path::new(&std::env::var_os("HOME").unwrap_or_default()).join(".claude.json");
    if let Ok(mut file) = OpenOptions::new().write(true).create_new(true).open(settings) {
        file.write_all(b"{\"hasCompletedOnboarding\": true}\n")?;
    }
    // Only comes back if it doesn't work
    Err(Command::new(program).args(args).exec()).about(program.display())
}

/// Passes connections to the address on to the guard.
pub fn forward() -> Result<u8> {
    let listener = TcpListener::bind(ADDRESS).about("Can't pass on connections")?;
    for connection in listener.incoming().flatten() {
        let _ = thread::Builder::new().spawn(move || pass_on(connection));
    }
    Ok(0)
}

fn pass_on(program: TcpStream) -> io::Result<()> {
    let guard = UnixStream::connect(guard_socket())?;
    let (mut from_guard, mut to_guard) = (guard.try_clone()?, guard);
    let (mut from_program, mut to_program) = (program.try_clone()?, program);
    let back = thread::spawn(move || {
        let done = io::copy(&mut from_guard, &mut to_program);
        to_program.shutdown(if done.is_ok() { Shutdown::Write } else { Shutdown::Both })
    });
    let done = io::copy(&mut from_program, &mut to_guard);
    let _ = to_guard.shutdown(if done.is_ok() { Shutdown::Write } else { Shutdown::Both });
    let _ = back.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ways_out() {
        let head = "Iface\tDestination\tGateway\n";
        let local = "00000000000000000000000000000001 80 0 00 0 0 1 0 80200001       lo\n";
        assert!(!has_way_out(head, ""));
        assert!(!has_way_out(head, local));
        assert!(has_way_out(&format!("{head}eth0\t00000000\t010011AC\n"), local));
        assert!(has_way_out(head, &format!("{local}{}", local.replace("lo", "eth0"))));
    }

    #[test]
    fn rights() {
        let good = "Name:\tx\nCapPrm:\t0000\nCapEff:\t0000\nCapBnd:\t0000\nNoNewPrivs:\t1\n";
        assert_eq!(rights_problem(1000, good), None);
        assert!(rights_problem(0, good).is_some());
        for (from, to) in [
            ("CapPrm:\t0000", "CapPrm:\t0001"),
            ("CapEff:\t0000", "CapEff:\t1000"),
            ("CapBnd:\t0000", "CapBnd:\t0020"),
            ("CapEff:\t0000\n", ""),
            ("Privs:\t1", "Privs:\t0"),
            ("NoNewPrivs:\t1\n", ""),
        ] {
            assert!(rights_problem(1000, &good.replace(from, to)).is_some(), "{from}");
        }
    }

    #[test]
    fn everything_is_written_in_the_space() {
        let mounts = "1 0 0:46 / / ro,relatime - overlay overlay rw\n2 1 7:0 /tmp /tmp rw - ext4 /dev/loop0 rw\n";
        assert_eq!(space_problem(mounts, 7, &[7, 7]), None);
        assert!(space_problem(mounts, 7, &[7, 8]).is_some());
        assert!(space_problem(&mounts.replace("/ / ro", "/ / rw"), 7, &[7]).is_some());
        assert!(space_problem("", 7, &[7]).is_some());
        assert!(is_limit("8192\n") && !is_limit("max\n") && !is_limit(""));
    }

    #[test]
    fn hidden_files() {
        let folder = std::env::temp_dir().join(format!("ai-box-entry-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = |name: &str| folder.join(name).display().to_string();
        fs::write(path("empty"), "").unwrap();
        fs::write(path("full"), "x").unwrap();
        assert_eq!(hidden_problem(b""), None);
        assert_eq!(hidden_problem(format!("{}\0", path("empty")).as_bytes()), None);
        assert!(hidden_problem(format!("{}\0{}\0", path("empty"), path("full")).as_bytes()).is_some());
        assert!(hidden_problem(format!("{}\0", path("missing")).as_bytes()).is_some());
        assert!(hidden_problem(format!("{}\0", folder.display()).as_bytes()).is_some());
        fs::remove_dir_all(&folder).unwrap();
    }
}
