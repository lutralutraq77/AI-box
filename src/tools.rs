//! Extra tools for the box: a browser, other languages, databases. You pick them, and they become part
//! of the image, so that Claude never needs administrator rights to have them.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use crate::engine::Engine;
use crate::json::{list, object, text};
use crate::names::Names;
use crate::{About, Result, say, stop};

/// A name, what it is for, and the Debian packages it stands for.
const GROUPS: [(&str, &str, &str); 10] = [
    ("browser", "Chromium, to try websites and take pictures", "chromium fonts-liberation fonts-noto-color-emoji"),
    ("c", "CMake, Ninja, Clang and GDB, for C and C++", "clang cmake gdb ninja-build pkg-config"),
    ("databases", "SQLite, PostgreSQL and Redis", "postgresql redis-server sqlite3"),
    ("documents", "Pandoc and PDF tools", "pandoc poppler-utils"),
    ("go", "Go", "golang"),
    ("java", "Java and Maven", "default-jdk-headless maven"),
    ("media", "FFmpeg and ImageMagick, for video, sound and pictures", "ffmpeg imagemagick"),
    ("php", "PHP and Composer", "composer php-cli php-curl php-mbstring php-sqlite3 php-xml"),
    ("ruby", "Ruby and Bundler", "bundler ruby-full"),
    ("rust", "Clippy and rustfmt, for Rust", "rust-clippy rustfmt"),
];
const MOST: usize = 100;

fn file(names: &Names) -> PathBuf {
    names.config.join("tools")
}

/// The name of a Debian package. It becomes a word on a command line while the box is built.
fn is_package(name: &str) -> bool {
    let good = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+.-".contains(&b);
    (2..=80).contains(&name.len()) && name.bytes().all(good) && name.as_bytes()[0].is_ascii_alphanumeric()
        // apt-get reads these endings as "remove it" and "install it"
        && !name.ends_with(['-', '+'])
}

/// A list of words, each once and in order. Says which one can't be a tool.
fn clean<'a>(words: impl IntoIterator<Item = &'a str>) -> Result<Vec<String>> {
    let words: BTreeSet<&str> = words.into_iter().flat_map(str::split_whitespace).collect();
    if let Some(bad) = words.iter().find(|word| !is_group(word) && !is_package(word)) {
        return stop(format!("Not a tool or a Debian package: {}", bad.escape_debug()));
    }
    if words.len() > MOST {
        return stop(format!("At most {MOST} tools fit into a box."));
    }
    Ok(words.into_iter().map(str::to_string).collect())
}

/// What was picked before and isn't any more.
fn left_out(old: &[String], new: &[String]) -> Vec<String> {
    old.iter().filter(|one| !new.contains(one)).cloned().collect()
}

fn is_group(word: &str) -> bool {
    GROUPS.iter().any(|(name, ..)| *name == word)
}

/// What you picked. A list that was spoiled by hand counts as none.
pub fn chosen(names: &Names) -> Vec<String> {
    clean([fs::read_to_string(file(names)).unwrap_or_default().as_str()]).unwrap_or_default()
}

/// The Debian packages that these tools stand for.
pub fn packages(tools: &[String]) -> String {
    let of = |tool: &String| match GROUPS.iter().find(|(name, ..)| name == tool) {
        Some((_, _, packages)) => packages.to_string(),
        None => tool.clone(),
    };
    let all: Vec<String> = tools.iter().map(of).collect();
    let all: BTreeSet<&str> = all.iter().flat_map(|some| some.split(' ')).collect();
    all.into_iter().collect::<Vec<_>>().join(" ")
}

/// What Claude reads about the box it is in.
pub fn about(tools: &[String]) -> String {
    let extra = match packages(tools) {
        none if none.is_empty() => "none. The user can add some with: ai-box tools".to_string(),
        some => some,
    };
    let chosen = if tools.is_empty() { "nothing yet".to_string() } else { format!("`{}`", tools.join(" ")) };
    include_str!("../image/about.md").replace("EXTRA_PACKAGES", &extra).replace("CHOSEN_TOOLS", &chosen)
}

/// `ai-box tools`: shows them, or builds the box again with new ones.
pub fn command(names: &Names, engine: impl FnOnce() -> Result<Engine>, words: &[String]) -> Result<()> {
    if words.is_empty() {
        let chosen = chosen(names);
        for (name, about, packages) in GROUPS {
            let mark = if chosen.iter().any(|one| one == name) { "*" } else { " " };
            println!("{mark} {name:10} {about} ({packages})");
        }
        let others: Vec<&String> = chosen.iter().filter(|one| !is_group(one)).collect();
        others.iter().for_each(|one| println!("* {one:10} a Debian package"));
        say("* is in your box. To have exactly these: ai-box tools go ffmpeg   To have none: ai-box tools none");
        return Ok(());
    }
    let new = match words {
        [none] if none == "none" => Vec::new(),
        words => clean(words.iter().map(String::as_str))?,
    };
    let engine = engine()?;
    let gone = left_out(&chosen(names), &new);
    if !gone.is_empty() {
        say(format!("This list replaces the one before. Not in the new box: {}", gone.join(", ")));
    }
    say("Building the box with these tools. A browser or a language can take a few minutes.");
    engine.build_with(names, &new)?;
    // Only now, so that a package that doesn't exist leaves the box as it was
    fs::create_dir_all(&names.config).about(names.config.display())?;
    let lines: String = new.iter().map(|one| format!("{one}\n")).collect();
    fs::write(file(names), lines).about("Can't store the list of tools")?;
    say(if new.is_empty() { "Done: no extra tools.".to_string() } else { format!("Done: {}", new.join(", ")) });
    Ok(())
}

/// The same for programs.
pub fn for_program(names: &Names) -> String {
    let groups = GROUPS.iter().map(|(name, about, packages)| {
        object(&[("name", text(name)), ("about", text(about)), ("packages", text(packages))])
    });
    object(&[("groups", list(groups)), ("chosen", list(chosen(names).iter().map(|one| text(one))))])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn only_names_of_packages_get_into_the_build() {
        for good in ["go", "ffmpeg", "g++-14", "libc6", "python3.13-venv", "0ad"] {
            assert!(is_package(good), "{good}");
        }
        for bad in ["", "a", "-y", "Go", "a b", "a;b", "$(id)", "vim-", "vim+", "../x", "a/b", "a=1", &"a".repeat(81)] {
            assert!(!is_package(bad), "{bad}");
        }
        assert!(clean(["go", "x;y"]).is_err());
        assert!(clean(of(&["aa"]).iter().map(String::as_str)).is_ok());
        let many: Vec<String> = (0..=MOST).map(|n| format!("a{n}")).collect();
        assert!(clean(many.iter().map(String::as_str)).is_err());
    }

    #[test]
    fn a_list_has_one_order_and_nothing_twice() {
        assert_eq!(clean(["php go", "c", "go"]).unwrap(), ["c", "go", "php"]);
        assert_eq!(packages(&of(&["go", "sqlite3", "databases"])), "golang postgresql redis-server sqlite3");
        assert_eq!(packages(&[]), "");
    }

    #[test]
    fn a_new_list_says_what_it_leaves_out() {
        assert_eq!(left_out(&of(&["browser", "go"]), &of(&["ffmpeg", "go"])), ["browser"]);
        assert!(left_out(&[], &of(&["go"])).is_empty());
    }

    #[test]
    fn every_group_holds_real_names() {
        for (name, about, packages) in GROUPS {
            assert!(is_group(name) && !about.is_empty());
            assert!(packages.split(' ').all(is_package), "{name}");
        }
        assert!(GROUPS.is_sorted());
    }

    #[test]
    fn claude_is_told_what_there_is() {
        assert!(about(&of(&["go"])).contains("golang"));
        assert!(about(&[]).contains("ai-box tools"));
        assert!(!about(&[]).contains("EXTRA_PACKAGES"));
        assert!(about(&of(&["go", "jq"])).contains("they picked is `go jq`"));
        assert!(about(&[]).contains("they picked is nothing yet"));
    }
}
