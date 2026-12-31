//! How much of the server the boxes may use together: a part of the disk that is only for them, and
//! a limit on memory, processes and processor time that Linux keeps for the group they are all in.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::names::Names;
use crate::{About, Result, stop};

pub const GB: u64 = 1 << 30;
/// Of all boxes together. A box alone gets half.
pub const PROCESSES: u32 = 16384;
pub const PROCESSES_IN_A_BOX: u32 = 8192;
/// More than this in GB is only suggested by nobody but the user.
const USUAL_SPACE: u64 = 50;
pub const SMALLEST_SPACE: u64 = 5;

pub const NOT_SET: &str = "AI Box has no limits yet, so a box could fill this server. To reserve disk space for it, \
     such as 50 GB: ai-box limits 50";

/// Whether the space is there, in the words of /proc/self/mountinfo. Without this check, an empty folder
/// on the server's own disk could take its place.
fn is_mounted(mounts: &str, space: &Path) -> bool {
    let last = mounts.lines().rfind(|line| line.split(' ').nth(4).is_some_and(|place| Path::new(place) == space));
    let kind = last.and_then(|line| line.split_once(" - ")).map(|(_, kind)| kind.split(' ').collect::<Vec<_>>());
    matches!(kind.as_deref(), Some(["ext4", from, ..]) if from.starts_with("/dev/loop"))
}

pub fn is_set(names: &Names) -> bool {
    fs::read_to_string("/proc/self/mountinfo").is_ok_and(|mounts| is_mounted(&mounts, &names.space))
}

/// Whether the space was made once, also when its disk isn't there now.
pub fn has_space(names: &Names) -> bool {
    memory_file(names).exists()
}

/// Stops if there is no limit on what a box can write.
pub fn need_space(names: &Names) -> Result<()> {
    if is_set(names) {
        return Ok(());
    }
    if has_space(names) {
        return stop(format!(
            "The disk space of AI Box isn't there: {} should be in {}. To put it back: ai-box limits",
            names.disk.display(),
            names.space.display()
        ));
    }
    stop(NOT_SET)
}

/// What a disk holds, in bytes.
#[derive(Debug, PartialEq)]
pub struct Disk {
    pub total: u64,
    pub free: u64,
}

impl Disk {
    /// The disk that a folder is on.
    pub fn of(folder: &Path) -> Result<Disk> {
        let output = Command::new("df").args(["-P", "-B1"]).arg(folder).output().about("df")?;
        read_df(&String::from_utf8_lossy(&output.stdout)).map_or_else(|| stop("Can't see how full the disk is."), Ok)
    }

    pub fn is_almost_full(&self) -> bool {
        self.free < self.total / 20
    }
}

fn read_df(text: &str) -> Option<Disk> {
    let mut words = text.lines().nth(1)?.split_whitespace().skip(1).map(|word| word.parse().ok());
    let (total, _, free) = (words.next()??, words.next()??, words.next()??);
    Some(Disk { total, free })
}

/// How many GB to begin with on a disk with this much free, or nothing if there isn't enough.
pub fn suggested(free: u64) -> Option<u64> {
    Some((free / GB / 2).min(USUAL_SPACE)).filter(|size| *size >= SMALLEST_SPACE)
}

/// What a folder really takes on the disk. What can't be read counts as nothing. Claude can fill a folder with
/// millions of files, so this is left to a program that is made for that.
pub fn size(top: &Path) -> u64 {
    let said = Command::new("du").args(["-s", "--block-size=1", "--"]).arg(top).stderr(Stdio::null()).output();
    let said = said.map(|end| String::from_utf8_lossy(&end.stdout).into_owned()).unwrap_or_default();
    said.split_whitespace().next().and_then(|size| size.parse().ok()).unwrap_or(0)
}

/// In words, such as 1.5 GB.
pub fn in_words(bytes: u64) -> String {
    let gb = bytes as f64 / GB as f64;
    match bytes {
        0 => "0 GB".to_string(),
        _ if gb < 0.1 => format!("{} MB", (bytes >> 20).max(1)),
        _ if gb < 10.0 => format!("{gb:.1} GB"),
        _ => format!("{gb:.0} GB"),
    }
}

/// The memory for all boxes together, in MB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Memory(pub u64);

impl Memory {
    /// Half of what the server has, or 1 GB if that is less and the server can spare it.
    pub fn usual(server: Memory) -> Memory {
        Memory((server.0 / 2).max(1024).min(Memory::most(server)))
    }

    /// The server keeps 1 GB for itself, or half of a small one.
    fn most(server: Memory) -> u64 {
        server.0 - (server.0 / 2).min(1024)
    }

    /// What someone typed, in GB.
    pub fn chosen(text: &str, server: Memory) -> Result<Memory> {
        let most = Memory::most(server) / 1024;
        if most == 0 {
            return stop("This server is too small to choose how much memory AI Box gets. Leave that number out.");
        }
        match text.parse::<u64>() {
            Ok(gb) if gb >= 1 && gb <= most => Ok(Memory(gb * 1024)),
            _ => stop(format!("Give the memory in whole GB, from 1 to {most} on this server.")),
        }
    }

    pub fn of_server() -> Result<Memory> {
        let text = fs::read_to_string("/proc/meminfo").about("Can't see how much memory there is")?;
        read_meminfo(&text).map_or_else(|| stop("Can't see how much memory there is."), Ok)
    }

    pub fn saved(names: &Names) -> Option<Memory> {
        fs::read_to_string(memory_file(names)).ok()?.trim().parse().ok().map(Memory)
    }

    pub fn save(self, names: &Names) -> Result<()> {
        fs::create_dir_all(&names.config).about(names.config.display())?;
        fs::write(memory_file(names), format!("{}\n", self.0)).about("Can't store the limits")
    }

    /// The limits of the group, as systemd wants them.
    pub fn settings(self) -> Vec<String> {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        vec![
            format!("MemoryMax={}M", self.0),
            // Swapping would slow down the whole server
            "MemorySwapMax=0".to_string(),
            format!("TasksMax={PROCESSES}"),
            format!("CPUQuota={}%", processor_time(cores)),
            // Where both want the processor, the rest of the server gets it first. 100 is usual.
            "CPUWeight=20".to_string(),
        ]
    }
}

fn read_meminfo(text: &str) -> Option<Memory> {
    let line = text.lines().find_map(|line| line.strip_prefix("MemTotal:"))?;
    line.trim().strip_suffix(" kB")?.trim().parse::<u64>().ok().map(|kb| Memory(kb / 1024))
}

fn memory_file(names: &Names) -> PathBuf {
    names.config.join("memory")
}

/// In hundredths of a core. One core stays free, or a part of it if there is only one.
fn processor_time(cores: usize) -> usize {
    if cores > 1 { (cores - 1) * 100 } else { 80 }
}

/// The folder in /sys/fs/cgroup of the group that a process is in, in the words of /proc/<pid>/cgroup.
/// Nothing if it isn't in that group.
fn group_folder(cgroup: &str, slice: &str) -> Option<PathBuf> {
    let path = cgroup.lines().find_map(|line| line.strip_prefix("0::/"))?;
    let parts: Vec<&str> = path.split('/').collect();
    let at = parts.iter().position(|part| *part == slice)?;
    Some(Path::new("/sys/fs/cgroup").join(parts[..=at].join("/")))
}

/// Whether a limit that Linux shows is a real one, and not above what was chosen.
fn holds(shown: Option<String>, most: u64) -> bool {
    shown.and_then(|text| text.trim().parse::<u64>().ok()).is_some_and(|limit| limit <= most)
}

/// Stops if the group that this process is in has no limits. Says whether processor time has one.
pub fn check_group(pid: &str, slice: &str, memory: Memory) -> Result<bool> {
    let cgroup = fs::read_to_string(format!("/proc/{}/cgroup", pid.trim())).unwrap_or_default();
    let Some(folder) = group_folder(&cgroup, slice) else {
        return stop("The boxes aren't in a group with limits, so Claude wasn't started.");
    };
    let read = |name: &str| fs::read_to_string(folder.join(name)).ok();
    if !holds(read("memory.max"), memory.0 << 20)
        || !holds(read("memory.swap.max").or(Some("0".to_string())), 0)
        || !holds(read("pids.max"), PROCESSES.into())
    {
        return stop(
            "The limits on memory and processes don't work, so Claude wasn't started. To set them again: ai-box limits",
        );
    }
    Ok(read("cpu.max").is_some_and(|text| !text.starts_with("max")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestProject;

    #[test]
    fn only_a_disk_of_its_own_counts_as_space() {
        let space = Path::new("/srv/ai-box/me");
        let line = |place: &str, kind: &str| format!("40 29 7:0 / {place} rw,nosuid shared:1 - {kind} rw\n");
        let good = line("/srv/ai-box/me", "ext4 /dev/loop0");
        assert!(is_mounted(&good, space));
        assert!(is_mounted(&(line("/", "ext4 /dev/sda1") + &good), space));
        for bad in [
            String::new(),
            line("/", "ext4 /dev/loop0"),
            line("/srv/ai-box/me/projects", "ext4 /dev/loop0"),
            line("/srv/ai-box/me", "ext4 /dev/sda1"),
            line("/srv/ai-box/me", "tmpfs /dev/loop0"),
            // Something else was put on top
            good.clone() + &line("/srv/ai-box/me", "tmpfs tmpfs"),
        ] {
            assert!(!is_mounted(&bad, space), "{bad}");
        }
    }

    #[test]
    fn disks() {
        let df = "Filesystem 1-blocks Used Available Capacity Mounted on\n/dev/loop0 2000 500 1400 27% /x\n";
        let disk = read_df(df).unwrap();
        assert_eq!(disk, Disk { total: 2000, free: 1400 });
        assert_eq!(read_df("df: nothing"), None);
        assert!(!disk.is_almost_full() && !Disk { total: 2000, free: 100 }.is_almost_full());
        assert!(Disk { total: 2000, free: 99 }.is_almost_full());
        let here = Disk::of(Path::new("/")).unwrap();
        assert!(here.total >= here.free && here.total > GB);
    }

    #[test]
    fn suggestions_leave_half_of_the_disk() {
        let sizes = [9, 10, 60, 100, 5000].map(|free| suggested(free * GB));
        assert_eq!(sizes, [None, Some(5), Some(30), Some(50), Some(50)]);
    }

    #[test]
    fn sizes_count_each_file_once() {
        let test = TestProject::new();
        test.write("a/b", &"x".repeat(100_000));
        let one = size(&test.0.path);
        assert!((100_000..150_000).contains(&one), "{one}");
        fs::hard_link(test.path("a/b"), test.path("a/c")).unwrap();
        std::os::unix::fs::symlink("/usr", test.path("link")).unwrap();
        assert!(size(&test.0.path) < one + 20_000);
        test.write("a/d", &"x".repeat(100_000));
        assert!(size(&test.0.path) >= one + 100_000);
        assert_eq!(size(&test.path("nothing")), 0);
    }

    #[test]
    fn words_for_sizes() {
        let words = [0, 5, 20 << 20, GB / 2, 3 * GB / 2, 50 * GB].map(in_words);
        assert_eq!(words, ["0 GB", "1 MB", "20 MB", "0.5 GB", "1.5 GB", "50 GB"]);
    }

    #[test]
    fn memory() {
        let server = read_meminfo("MemFree: 1 kB\nMemTotal:       16384000 kB\n").unwrap();
        assert_eq!(server, Memory(16000));
        assert_eq!(read_meminfo("MemFree: 1 kB\n"), None);
        assert!(Memory::of_server().unwrap().0 > 256);
        assert_eq!(Memory::usual(server), Memory(8000));
        let small = [2500, 1970, 960].map(|server| Memory::usual(Memory(server)).0);
        assert_eq!(small, [1250, 985, 480]);
        assert_eq!(Memory::usual(Memory(2047)), Memory(1024));
        let none = Memory::chosen("1", Memory(1970)).unwrap_err();
        assert!(none.text.contains("Leave that number out"), "{}", none.text);
        assert_eq!(Memory::chosen("1", server).unwrap(), Memory(1024));
        assert_eq!(Memory::chosen("14", server).unwrap(), Memory(14 * 1024));
        for bad in ["0", "15", "-1", "x", "", "1.5"] {
            assert!(Memory::chosen(bad, server).is_err(), "{bad}");
        }
        let settings = Memory(2048).settings();
        for part in ["MemoryMax=2048M", "MemorySwapMax=0", "TasksMax=16384", "CPUWeight=20"] {
            assert!(settings.contains(&part.to_string()), "{part}");
        }
        assert_eq!([1, 2, 8].map(processor_time), [80, 100, 700]);
    }

    #[test]
    fn the_group_is_found_in_what_linux_says() {
        let slice = "aibox1000.slice";
        let docker = group_folder("0::/aibox1000.slice/docker-1.scope\n", slice);
        assert_eq!(docker, Some("/sys/fs/cgroup/aibox1000.slice".into()));
        let podman = group_folder("0::/user.slice/user@1000.service/aibox1000.slice/x.scope/container\n", slice);
        assert_eq!(podman, Some("/sys/fs/cgroup/user.slice/user@1000.service/aibox1000.slice".into()));
        for other in
            ["", "0::/system.slice/docker-1.scope\n", "0::/xaibox1000.slice/a\n", "4:memory:/aibox1000.slice/a\n"]
        {
            assert_eq!(group_folder(other, slice), None, "{other}");
        }
        assert!(check_group("self", slice, Memory(1024)).is_err());
    }

    #[test]
    fn only_a_number_that_is_small_enough_is_a_limit() {
        let shown = |text: &str| holds(Some(text.to_string()), 100);
        assert!(shown("100\n") && shown("0"));
        assert!(!shown("101") && !shown("max\n") && !shown("") && !holds(None, 100));
    }
}
