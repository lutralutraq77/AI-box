//! The sites that the box may reach.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::folder::Project;
use crate::{About, Result, say, stop};

/// Allowed for every project.
pub const ALWAYS: &str = include_str!("../image/allowed-sites");

pub fn file(project: &Project) -> PathBuf {
    project.config.join("allowed-sites")
}

fn is_label(label: &str) -> bool {
    let fine = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
    (1..=63).contains(&label.len())
        && label.chars().all(fine)
        && !label.starts_with('-')
        && !label.ends_with(['-', '_'])
}

/// A site's name in small letters, such as `example.com`. Never an address made of numbers.
pub fn is_name(name: &str) -> bool {
    let labels: Vec<&str> = name.split('.').collect();
    name.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|label| is_label(label))
        && labels.last().is_some_and(|last| last.len() >= 2 && last.starts_with(|c: char| c.is_ascii_lowercase()))
}

/// One name per line, `*.` in front for everything below it, `#` for a remark.
pub fn read(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim().to_ascii_lowercase())
        .filter(|line| !line.is_empty())
        .collect()
}

pub fn is_allowed(name: &str, rules: &BTreeSet<String>) -> bool {
    rules.contains(name) || name.match_indices('.').any(|(dot, _)| rules.contains(&format!("*{}", &name[dot..])))
}

fn read_file(path: &Path) -> Vec<String> {
    fs::read_to_string(path).unwrap_or_default().lines().map(str::to_string).collect()
}

fn write_file(path: &Path, lines: &[String]) -> Result<()> {
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).about("Can't store the list of sites")
}

pub fn allow(project: &Project, site: Option<&str>) -> Result<()> {
    let path = file(project);
    let mut lines = read_file(&path);
    let Some(site) = site else {
        println!("Always allowed:");
        read(ALWAYS).iter().for_each(|site| println!("  {site}"));
        println!("Allowed for this project:");
        lines.iter().for_each(|site| println!("  {site}"));
        return Ok(());
    };
    let site = site.to_ascii_lowercase();
    if !is_name(site.strip_prefix("*.").unwrap_or(&site)) {
        return stop(
            "Give only the site's name, such as github.com or *.example.com. Addresses made of numbers can't be allowed.",
        );
    }
    if !lines.contains(&site) {
        lines.push(site.clone());
        fs::create_dir_all(&project.config).about("Can't store the list of sites")?;
        write_file(&path, &lines)?;
    }
    say(format!("This project can now reach {site}. It works straight away. Claude can also send things there."));
    Ok(())
}

pub fn block(project: &Project, site: Option<&str>) -> Result<()> {
    let Some(site) = site.map(str::to_ascii_lowercase) else {
        return stop("Which site? For example: claude-box block github.com");
    };
    let path = file(project);
    let mut lines = read_file(&path);
    if !lines.contains(&site) {
        let site = site.escape_debug();
        return stop(format!("{site} isn't on this project's list. See: claude-box allow"));
    }
    lines.retain(|line| *line != site);
    write_file(&path, &lines)?;
    say(format!("This project can't reach {site} any more."));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestProject;

    #[test]
    fn names_and_what_only_looks_like_one() {
        for name in ["example.com", "a.b-c.example.co", "x_y.example.com", "1.example.com", "xn--bcher-kva.example"] {
            assert!(is_name(name), "{name}");
        }
        let long = format!("{}.com", "a".repeat(64));
        let longer = format!("{}com", "abcdefg.".repeat(32));
        for name in [
            "",
            "com",
            "localhost",
            "1.1.1.1",
            "192.168.1.1",
            "2130706433",
            "0x7f.1",
            "[::1]",
            "a..com",
            ".a.com",
            "a.com.",
            "-a.com",
            "a-.com",
            "A.com",
            "a b.com",
            "a.c",
            "a.1com",
            "a/b.com",
            "*.a.com",
            &long,
            &longer,
        ] {
            assert!(!is_name(name), "{name}");
        }
    }

    #[test]
    fn rules() {
        let rules = read("# remark\nGood.example # why\n\n*.wide.example\n");
        for name in ["good.example", "a.wide.example", "a.b.wide.example"] {
            assert!(is_allowed(name, &rules), "{name}");
        }
        for name in ["other.example", "x.good.example", "evilgood.example", "wide.example", "awide.example", "example"]
        {
            assert!(!is_allowed(name, &rules), "{name}");
        }
    }

    #[test]
    fn the_list_for_everyone_is_valid_and_has_no_stars() {
        let always = read(ALWAYS);
        assert!(always.contains("api.anthropic.com"));
        assert!(always.iter().all(|name| is_name(name)));
    }

    #[test]
    fn allowing_and_blocking() {
        let test = TestProject::new();
        let project = &test.0;
        let list = || fs::read_to_string(file(project)).unwrap_or_default();
        for bad in ["192.168.1.1", "https://example.com", "*.com", "*", ""] {
            assert!(allow(project, Some(bad)).is_err(), "{bad}");
        }
        assert_eq!(list(), "");
        for site in ["Example.com", "example.com", "*.example.org", "github.com"] {
            allow(project, Some(site)).unwrap();
        }
        assert_eq!(list(), "example.com\n*.example.org\ngithub.com\n");
        assert!(block(project, Some("example.org")).is_err());
        assert!(block(project, None).is_err());
        block(project, Some("*.Example.org")).unwrap();
        assert_eq!(list(), "example.com\ngithub.com\n");
    }
}
