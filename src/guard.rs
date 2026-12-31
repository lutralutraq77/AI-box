//! The network guard: the only way out of the box.
//!
//! Runs in a container of its own, listens on a socket file, and passes on encrypted connections to
//! allowed sites and nothing else. It checks the name that is asked for, that the name doesn't lead
//! to a private address (such as your home network), and that the connection really is for that site.

use std::ffi::OsString;
use std::fmt::Display;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use crate::{About, Result, sites, stop, tls};

/// Asked for by the box itself, to see that the guard says no.
pub const SELF_TEST: &str = "self-test.invalid";
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_HEAD: u64 = 16384;
/// Or a box could fill the server's disk by asking again and again
const MAX_LOG: u64 = 1 << 20;

pub fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or_else(|| is_public_v6(ip), is_public_v4),
    }
}

/// Everything in IANA's list of special addresses is refused.
fn is_public_v4(ip: Ipv4Addr) -> bool {
    let special = match ip.octets() {
        [0 | 10 | 127, ..] => true,
        [100, b, ..] => (64..128).contains(&b),
        [169, 254, ..] | [192, 168, ..] | [198, 18 | 19, ..] => true,
        [172, b, ..] => (16..32).contains(&b),
        [192, 0, 0 | 2, _] | [192, 88, 99, _] | [198, 51, 100, _] | [203, 0, 113, _] => true,
        [a, ..] => a >= 224,
    };
    !special
}

/// Only addresses that are given out for the internet, and of those not the ones for other uses or
/// that can lead back to a private one by translation.
fn is_public_v6(ip: Ipv6Addr) -> bool {
    let [a, b, ..] = ip.segments();
    let given_out = a & 0xe000 == 0x2000;
    let special = (a == 0x2001 && b < 0x0200) || (a == 0x2001 && b == 0x0db8) || a == 0x2002 || a & 0xfff0 == 0x3ff0;
    given_out && !special
}

/// Why a connection doesn't go through.
#[derive(Debug, PartialEq)]
enum No {
    Refused(String),
    Failed(String),
}

fn refuse<T>(reason: &str) -> std::result::Result<T, No> {
    Err(No::Refused(reason.to_string()))
}

/// The site in a `CONNECT name:port` line.
fn target(line: &str) -> std::result::Result<String, No> {
    let words: Vec<&str> = line.split(' ').collect();
    let ["CONNECT", address, _] = words[..] else {
        return refuse("only encrypted connections are allowed");
    };
    let (name, port) = address.rsplit_once(':').unwrap_or((address, ""));
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix('.').unwrap_or(&name);
    if !sites::is_name(name) {
        return refuse("not a site name");
    }
    if port != "443" {
        return refuse("only port 443 is allowed");
    }
    Ok(name.to_string())
}

/// How the guard reaches the internet. The tests put a pretend one in its place.
trait Internet: Send + Sync + 'static {
    fn find(&self, name: &str) -> io::Result<Vec<IpAddr>>;
    fn open(&self, address: IpAddr) -> io::Result<TcpStream>;
}

struct RealInternet;

impl Internet for RealInternet {
    fn find(&self, name: &str) -> io::Result<Vec<IpAddr>> {
        // Looking up a name can't be given a time limit, so do it on the side
        let (sender, answer) = mpsc::channel();
        let name = name.to_string();
        thread::spawn(move || sender.send((name.as_str(), 443).to_socket_addrs().map(Vec::from_iter)));
        let found = answer.recv_timeout(TIMEOUT).map_err(|_| io::ErrorKind::TimedOut)??;
        Ok(found.iter().map(SocketAddr::ip).collect())
    }

    fn open(&self, address: IpAddr) -> io::Result<TcpStream> {
        TcpStream::connect_timeout(&SocketAddr::new(address, 443), TIMEOUT)
    }
}

struct Guard<I> {
    rules: Vec<PathBuf>,
    log: PathBuf,
    log_is_full: AtomicBool,
    internet: I,
}

impl<I: Internet> Guard<I> {
    fn log(&self, what: &str, name: &str, reason: impl Display) {
        let Ok(mut log) = OpenOptions::new().append(true).create(true).open(&self.log) else { return };
        if log.metadata().is_ok_and(|data| data.len() < MAX_LOG) {
            let _ = log.write_all(format!("{what}\t{name}\t{reason}\n").as_bytes());
        } else if !self.log_is_full.swap(true, Ordering::Relaxed) {
            let _ = log.write_all(b"full\t-\tthis log is full, so what came later is missing\n");
        }
    }

    /// Read again for every connection, so that a change works straight away.
    fn is_allowed(&self, name: &str) -> bool {
        // The box starts only after it heard this no
        name != SELF_TEST
            && self
                .rules
                .iter()
                .filter_map(|path| fs::read_to_string(path).ok())
                .any(|text| sites::is_allowed(name, &sites::read(&text)))
    }

    fn connect(&self, name: &str) -> std::result::Result<TcpStream, No> {
        let mut addresses = self.internet.find(name).unwrap_or_default();
        if addresses.is_empty() {
            return Err(No::Failed(format!("can't find {name}")));
        }
        if !addresses.iter().all(|address| is_public(*address)) {
            return refuse("it leads to a private address");
        }
        addresses.sort_by_key(IpAddr::is_ipv6);
        addresses
            .iter()
            .find_map(|address| self.internet.open(*address).ok())
            .ok_or_else(|| No::Failed(format!("can't reach {name}")))
    }

    fn handle(&self, box_side: UnixStream) -> io::Result<()> {
        box_side.set_read_timeout(Some(TIMEOUT))?;
        let mut writer = box_side.try_clone()?;
        let mut reader = BufReader::new(box_side);
        let line = read_head(&mut reader)?;

        let site =
            target(&line).and_then(|name| if self.is_allowed(&name) { Ok(name) } else { refuse("not on the list") });
        let opened = site.and_then(|name| self.connect(&name).map(|remote| (name, remote)));
        let (name, remote) = match opened {
            Ok(opened) => opened,
            Err(no) => {
                let name = asked_for(&line);
                let (status, text) = match no {
                    No::Refused(reason) => {
                        if name != SELF_TEST {
                            self.log("blocked", &name, &reason);
                        }
                        ("403 Blocked by ai-box", format!("ai-box blocked {name}: {reason}\n"))
                    }
                    No::Failed(reason) => {
                        self.log("failed", &name, &reason);
                        ("502 Bad Gateway", format!("ai-box: {reason}\n"))
                    }
                };
                return write!(writer, "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{text}", text.len());
            }
        };

        writer.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")?;
        let hello = tls::read_hello(&mut reader).and_then(|(raw, hello)| {
            if tls::server_name(&hello)? == name {
                Ok(raw)
            } else {
                Err(io::Error::new(io::ErrorKind::InvalidData, "it asks for a different site than it says"))
            }
        });
        let raw = match hello {
            Ok(raw) => raw,
            Err(error) => {
                if error.kind() == io::ErrorKind::InvalidData {
                    self.log("blocked", &name, error);
                }
                return writer.shutdown(Shutdown::Both);
            }
        };
        self.log("allowed", &name, "");
        writer.set_read_timeout(None)?;
        pass_on(raw, reader, writer, remote)
    }
}

/// The first line, after reading everything up to the empty line.
fn read_head(reader: &mut impl BufRead) -> io::Result<String> {
    let mut head = reader.take(MAX_HEAD);
    let mut first = None;
    loop {
        let mut line = Vec::new();
        head.read_until(b'\n', &mut line)?;
        if !line.ends_with(b"\n") {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let line = String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']).to_string();
        match (&first, line.is_empty()) {
            (Some(_), true) => return Ok(first.unwrap_or_default()),
            (None, _) => first = Some(line),
            _ => {}
        }
    }
}

/// What was asked for, in a form that can't spoil the log.
fn asked_for(line: &str) -> String {
    if let Ok(name) = target(line) {
        return name;
    }
    let word = line.split(' ').nth(1).unwrap_or("?");
    let safe = |c: char| if c.is_ascii_alphanumeric() || "._:/-[]".contains(c) { c } else { '?' };
    word.chars().take(200).map(safe).collect()
}

/// Passes everything on in both directions until both sides are done.
fn pass_on(raw: Vec<u8>, mut from_box: BufReader<UnixStream>, to_box: UnixStream, remote: TcpStream) -> io::Result<()> {
    let mut to_remote = remote.try_clone()?;
    let mut from_remote = remote;
    let mut to_box = to_box;
    let back = thread::spawn(move || {
        let done = io::copy(&mut from_remote, &mut to_box);
        let _ = to_box.shutdown(if done.is_ok() { Shutdown::Write } else { Shutdown::Both });
    });
    let done = to_remote.write_all(&raw).and_then(|()| io::copy(&mut from_box, &mut to_remote));
    let _ = to_remote.shutdown(if done.is_ok() { Shutdown::Write } else { Shutdown::Both });
    let _ = back.join();
    Ok(())
}

fn listen<I: Internet>(guard: Guard<I>, listener: UnixListener) {
    let guard = Arc::new(guard);
    for connection in listener.incoming() {
        match connection {
            Ok(connection) => {
                let guard = Arc::clone(&guard);
                // Without a thread for it, the connection is closed
                let _ = thread::Builder::new().spawn(move || guard.handle(connection));
            }
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// `guard <socket file> <log file> <file with rules>...`
pub fn main(args: &[OsString]) -> Result<u8> {
    let [socket, log, rules @ ..] = args else { return stop("The guard needs a socket file and a log file.") };
    let socket = PathBuf::from(socket);
    // Gets its final name only once it answers
    let new = socket.with_extension("new");
    let listener = UnixListener::bind(&new).about("The guard can't listen")?;
    fs::rename(&new, &socket).about("The guard can't listen")?;
    let guard = Guard {
        rules: rules.iter().map(PathBuf::from).collect(),
        log: PathBuf::from(log),
        log_is_full: AtomicBool::new(false),
        internet: RealInternet,
    };
    guard.log("started", "-", "");
    listen(guard, listener);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::tests::hello;
    use std::net::TcpListener;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU32;

    #[test]
    fn only_public_addresses() {
        for address in [
            "1.1.1.1",
            "100.63.0.1",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.0.1.1",
            "223.1.1.1",
            "198.17.0.1",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "::ffff:1.1.1.1",
        ] {
            assert!(is_public(address.parse().unwrap()), "{address}");
        }
        for address in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.1",
            "192.0.2.1",
            "192.88.99.1",
            "192.168.0.1",
            "198.18.0.1",
            "198.19.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fe80::1",
            "fd00::1",
            "ff02::1",
            "::ffff:192.168.0.1",
            "::ffff:127.0.0.1",
            "::192.168.0.1",
            "64:ff9b::c0a8:1",
            "64:ff9b:1::1",
            "2002:c0a8:1::1",
            "2001::1",
            "2001:db8::1",
            "3fff::1",
            "5f00::1",
            "100::1",
        ] {
            assert!(!is_public(address.parse().unwrap()), "{address}");
        }
    }

    /// Names lead where the test says, and every site is a program in the test.
    struct Pretend {
        site: SocketAddr,
        opened: Arc<Mutex<Vec<IpAddr>>>,
    }

    impl Internet for Pretend {
        fn find(&self, name: &str) -> io::Result<Vec<IpAddr>> {
            let addresses: &[&str] = match name {
                "good.example" | "a.wide.example" | "other.example" => &["1.1.1.1"],
                "second.example" => &["2606:4700::1", "9.9.9.9", "1.1.1.1"],
                "down.example" => &["9.9.9.9"],
                "home.example" => &["192.168.1.10"],
                "mixed.example" => &["1.1.1.1", "127.0.0.1"],
                "mapped.example" => &["::ffff:10.0.0.1"],
                _ => return Err(io::ErrorKind::NotFound.into()),
            };
            Ok(addresses.iter().map(|address| address.parse().unwrap()).collect())
        }

        fn open(&self, address: IpAddr) -> io::Result<TcpStream> {
            self.opened.lock().unwrap().push(address);
            if address.to_string() == "1.1.1.1" {
                TcpStream::connect(self.site)
            } else {
                Err(io::ErrorKind::TimedOut.into())
            }
        }
    }

    struct Setup {
        folder: PathBuf,
        opened: Arc<Mutex<Vec<IpAddr>>>,
        got: Arc<Mutex<Vec<u8>>>,
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }

    impl Setup {
        fn new() -> Setup {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let number = COUNT.fetch_add(1, Ordering::Relaxed);
            let folder = std::env::temp_dir().join(format!("ai-box-guard-{}-{number}", std::process::id()));
            fs::create_dir_all(&folder).unwrap();
            let rules = "good.example\nhome.example\nmixed.example\nmapped.example\nmissing.example\n\
                         down.example\nsecond.example\n*.wide.example\n";
            fs::write(folder.join("rules"), rules).unwrap();

            // Answers after the first message, then keeps what comes until the other side is done
            let site = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = site.local_addr().unwrap();
            let got = Arc::new(Mutex::new(Vec::new()));
            let store = Arc::clone(&got);
            thread::spawn(move || {
                for connection in site.incoming() {
                    let mut connection = connection.unwrap();
                    let mut buffer = [0; 65536];
                    let size = connection.read(&mut buffer).unwrap_or(0);
                    store.lock().unwrap().extend(&buffer[..size]);
                    let _ = connection.write_all(b"answer");
                    let _ = connection.read_to_end(&mut store.lock().unwrap());
                    let _ = connection.write_all(b" and goodbye");
                }
            });

            let opened = Arc::new(Mutex::new(Vec::new()));
            let guard = Guard {
                rules: vec![folder.join("rules"), folder.join("more-rules")],
                log: folder.join("log"),
                log_is_full: AtomicBool::new(false),
                internet: Pretend { site: address, opened: Arc::clone(&opened) },
            };
            let listener = UnixListener::bind(folder.join("guard")).unwrap();
            thread::spawn(move || listen(guard, listener));
            Setup { folder, opened, got }
        }

        /// Sends a first line and, if the guard says yes, a first message. Returns the status and the answer.
        fn ask(&self, line: &str, first: &[u8]) -> (String, String) {
            let mut connection = UnixStream::connect(self.folder.join("guard")).unwrap();
            connection.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            connection.write_all(format!("{line}\r\nHost: x\r\n\r\n").as_bytes()).unwrap();
            let mut reader = BufReader::new(connection.try_clone().unwrap());
            let head = read_head(&mut reader).unwrap();
            // The guard may have hung up already
            let _ = connection.write_all(first);
            let _ = connection.shutdown(Shutdown::Write);
            let mut answer = Vec::new();
            let _ = reader.read_to_end(&mut answer);
            (head.split(' ').nth(1).unwrap().to_string(), String::from_utf8(answer).unwrap())
        }

        fn status(&self, name: &str) -> String {
            self.ask(&format!("CONNECT {name}:443 HTTP/1.1"), b"").0
        }

        fn log(&self) -> String {
            fs::read_to_string(self.folder.join("log")).unwrap_or_default()
        }
    }

    #[test]
    fn allowed_site_is_passed_on_unchanged() {
        let setup = Setup::new();
        let first = hello(&["good.example"], 9999);
        let (status, answer) = setup.ask("CONNECT Good.example.:443 HTTP/1.1", &first);
        assert_eq!((status.as_str(), answer.as_str()), ("200", "answer and goodbye"));
        assert_eq!(*setup.got.lock().unwrap(), first);
        assert_eq!(setup.log(), "allowed\tgood.example\t\n");
        assert_eq!(setup.status("a.wide.example"), "200");
    }

    #[test]
    fn everything_else_is_refused_before_any_connection() {
        let setup = Setup::new();
        for line in [
            "CONNECT other.example:443 HTTP/1.1",
            "CONNECT wide.example:443 HTTP/1.1",
            "CONNECT good.example.evil.example:443 HTTP/1.1",
            "CONNECT good.example:22 HTTP/1.1",
            "CONNECT good.example HTTP/1.1",
            "CONNECT 1.1.1.1:443 HTTP/1.1",
            "CONNECT [::1]:443 HTTP/1.1",
            "CONNECT localhost:443 HTTP/1.1",
            "GET http://good.example/ HTTP/1.1",
            "CONNECT good.example\t:443 HTTP/1.1",
            "nonsense",
        ] {
            assert_eq!(setup.ask(line, b"").0, "403", "{line}");
        }
        assert!(setup.opened.lock().unwrap().is_empty());
    }

    #[test]
    fn allowed_name_that_leads_home_is_refused() {
        let setup = Setup::new();
        for name in ["home.example", "mixed.example", "mapped.example"] {
            assert_eq!(setup.status(name), "403", "{name}");
            assert!(setup.log().contains(&format!("blocked\t{name}\tit leads to a private address")));
        }
        assert!(setup.opened.lock().unwrap().is_empty());
    }

    #[test]
    fn site_that_is_down_fails_and_other_addresses_are_tried() {
        let setup = Setup::new();
        assert_eq!(setup.status("missing.example"), "502");
        assert_eq!(setup.status("down.example"), "502");
        assert!(setup.log().contains("failed\tdown.example\tcan't reach down.example"));
        setup.opened.lock().unwrap().clear();
        assert_eq!(setup.status("second.example"), "200");
        let opened: Vec<String> = setup.opened.lock().unwrap().iter().map(IpAddr::to_string).collect();
        assert_eq!(opened, ["9.9.9.9", "1.1.1.1"]);
    }

    #[test]
    fn connection_for_another_site_is_cut_off() {
        let setup = Setup::new();
        let firsts = [
            hello(&["other.example"], 9999),
            hello(&["other.example"], 40),
            hello(&[], 9999),
            hello(&["good.example", "other.example"], 9999),
            b"POST / HTTP/1.1\r\nHost: evil.example\r\n\r\n".to_vec(),
        ];
        for (count, first) in firsts.iter().enumerate() {
            let (status, answer) = setup.ask("CONNECT good.example:443 HTTP/1.1", first);
            assert_eq!((status.as_str(), answer.as_str()), ("200", ""));
            assert_eq!(setup.log().matches("blocked\tgood.example").count(), count + 1);
        }
        assert!(setup.got.lock().unwrap().is_empty());
        assert!(!setup.log().contains("allowed"));
    }

    #[test]
    fn new_rule_works_without_a_restart() {
        let setup = Setup::new();
        assert_eq!(setup.status("other.example"), "403");
        fs::write(setup.folder.join("more-rules"), "other.example\n").unwrap();
        assert_eq!(setup.status("other.example"), "200");
    }

    #[test]
    fn with_every_site_open_the_home_network_and_the_self_test_stay_closed() {
        let setup = Setup::new();
        fs::write(setup.folder.join("more-rules"), "*\n").unwrap();
        assert_eq!(setup.status("other.example"), "200");
        for name in ["home.example", "mixed.example", SELF_TEST] {
            assert_eq!(setup.status(name), "403", "{name}");
        }
        for line in ["CONNECT 192.168.1.1:443 HTTP/1.1", "CONNECT other.example:22 HTTP/1.1"] {
            assert_eq!(setup.ask(line, b"").0, "403", "{line}");
        }
        assert_eq!(setup.opened.lock().unwrap().len(), 1);
    }

    #[test]
    fn log_cannot_be_forged_and_leaves_out_the_self_test() {
        let setup = Setup::new();
        assert_eq!(setup.status(SELF_TEST), "403");
        assert_eq!(setup.log(), "");
        setup.ask("CONNECT x\tallowed\x1b[0m\rfake.example:443 HTTP/1.1", b"");
        assert_eq!(setup.log(), "blocked\tx?allowed?[0m?fake.example:443\tnot a site name\n");
    }

    #[test]
    fn log_stops_growing_and_says_so() {
        let setup = Setup::new();
        let before = "x".repeat(MAX_LOG as usize - 1);
        fs::write(setup.folder.join("log"), &before).unwrap();
        for _ in 0..3 {
            assert_eq!(setup.status("other.example"), "403");
        }
        let log = setup.log();
        let added = &log[before.len()..];
        assert_eq!(added.lines().count(), 2, "{added}");
        assert!(added.starts_with("blocked\tother.example") && added.contains("\nfull\t-\t"), "{added}");
    }

    #[test]
    fn endless_first_line_is_given_up() {
        let mut endless = BufReader::new(io::repeat(b'a'));
        assert!(read_head(&mut endless).is_err());
        assert!(read_head(&mut &b"CONNECT a HTTP/1.1\r\nno end"[..]).is_err());
    }
}
