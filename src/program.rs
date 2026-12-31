//! `ai-box program ...`: what other programs ask, such as a page that shows your boxes. The answers
//! are JSON on one line. Nothing here is for inside the box: it has no ai-box that answers.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;

use crate::folder::Project;
use crate::json::{list, object, text};
use crate::names::Names;
use crate::walk::{Entry, show, walk};
use crate::{Result, engine, git, limits, secrets, session, sites, store, tools};

/// Goes up when an answer changes in a way that old programs don't understand.
const VERSION: u32 = 2;

const HELP: &str = "\
What other programs can ask. All but state, build, tools, login and new are about the folder they run in.

  ai-box program state         whether the container program works, a box is built, and you are signed in
  ai-box program build         build the box if there is none
  ai-box program tools         the extra tools there are, and the ones that were picked
  ai-box program login         print Claude's address, read the code, and store the sign-in
  ai-box program look          what Claude can see, reach and did in this folder
  ai-box program sites         read a new list of sites, one per line; * is every site
  ai-box program once <site>   open a site for the session that is running
  ai-box program new <name>    make an empty project and print where it is
  ai-box program move          copy the project in this folder into the space, and print where it is now. A number
                               goes behind its name if that is taken there
  ai-box program seen          the changes to git's settings were looked at
";

pub fn run(names: &Names, what: Option<&str>, word: Option<&str>) -> Result<u8> {
    match what {
        Some("state") => println!("{}", state(names)?),
        Some("build") => engine::find(names)?.need_image(names)?,
        Some("tools") => println!("{}", tools::for_program(names)),
        Some("login") => {
            session::login_for_program(names, &engine::find(names)?)?;
            println!("{}", object(&[("done", "true".into())]));
        }
        Some("look") => println!("{}", look(names)?),
        Some("sites") => {
            let mut given = String::new();
            std::io::stdin().take(1 << 20).read_to_string(&mut given)?;
            session::replace_sites(names, &Project::even_outside(names)?, &given)?;
        }
        Some("once") => session::allow_once(names, &Project::here(names)?, word.unwrap_or_default())?,
        Some("new") => println!("{}", placed(&store::new_project(names, word.unwrap_or_default())?)),
        Some("move") => println!("{}", placed(&store::move_in(&engine::find(names)?, names, true)?)),
        Some("seen") => git::seen(&Project::even_outside(names)?),
        _ => print!("{HELP}"),
    }
    Ok(0)
}

fn placed(path: &Path) -> String {
    object(&[("path", text(&path.to_string_lossy()))])
}

fn state(names: &Names) -> Result<String> {
    let mut fields = vec![("program", VERSION.to_string())];
    let signed_in = std::fs::read_to_string(names.token()).is_ok_and(|token| !token.trim().is_empty());
    fields.push(("signed_in", signed_in.to_string()));
    let problems = match engine::look(names) {
        Ok(engine) => {
            let built = engine.has_image(names)?;
            let version = if built { engine.claude_version(names) } else { None };
            // Such as: 2.1.0 (Claude Code)
            let version = version.as_deref().and_then(|all| all.split(' ').next()).unwrap_or_default().to_string();
            fields.push(("engine", text(&engine.name)));
            fields.push(("built", built.to_string()));
            fields.push(("claude", text(&version)));
            let kind = if limits::has_space(names) { "unmounted" } else { "limits" };
            limits::need_space(names).err().map(|stop| vec![(kind, stop.text)]).unwrap_or_default()
        }
        Err(problems) if problems.is_empty() => vec![("none", "Podman is needed.".to_string())],
        Err(problems) => problems,
    };
    let (disk, suggested) = store::for_program(names)?;
    if limits::is_set(names) {
        let memory = limits::Memory::saved(names).map_or(0, |memory| memory.0 << 20);
        let numbers = [("total", disk.total), ("free", disk.free), ("memory", memory)];
        fields.push(("space", object(&numbers.map(|(name, number)| (name, number.to_string())))));
        fields.push(("projects", text(&names.projects().to_string_lossy())));
    } else {
        fields.push(("suggested", suggested.map_or("null".into(), |size| (size / limits::GB).to_string())));
    }
    fields.push(("problems", list(problems.iter().map(|(kind, words)| problem(kind, words)))));
    Ok(object(&fields))
}

fn problem(kind: &str, words: &str) -> String {
    object(&[("kind", text(kind)), ("text", text(words))])
}

fn look(names: &Names) -> Result<String> {
    let (project, refused) = Project::look(names)?;
    if let Some((kind, words)) = refused {
        return Ok(object(&[("problem", problem(kind, words))]));
    }
    let entries = match walk(&project.path) {
        Ok(entries) => entries,
        Err(closed) => return Ok(object(&[("problem", problem("closed", &closed.text))])),
    };
    let hidden = secrets::find(&project.path, &entries)?;
    let password = git::check_passwords(&entries).err().map_or("null".to_string(), |stop| text(&stop.text));
    let own = std::fs::read_to_string(sites::file(&project)).unwrap_or_default();
    let log = session::guard_log(names, &project);
    Ok(object(&[
        ("problem", "null".into()),
        ("files", count(&entries).to_string()),
        ("used", store::used(&project).to_string()),
        ("free", limits::Disk::of(&names.space)?.free.to_string()),
        ("hidden", list(hidden.iter().map(|file| text(&show(project.below(file)))))),
        ("password", password),
        ("always", texts(sites::always(&project))),
        ("sites", texts(sites::read(&own))),
        ("running", session::is_running(names, &project).to_string()),
        ("log", log.map_or("null".to_string(), |log| list(asked(&log)))),
        ("git_changed", texts(git::unseen(&project))),
    ]))
}

fn texts(all: BTreeSet<String>) -> String {
    list(all.iter().map(|one| text(one)))
}

/// The files in a folder, without the ones that git keeps for itself.
fn count(entries: &[Entry]) -> usize {
    let in_git = |entry: &&Entry| entry.path.components().any(|part| part.as_os_str() == OsStr::new(".git"));
    entries.iter().filter(|entry| !entry.kind.is_dir() && !in_git(entry)).count()
}

/// Each line of the guard's log once, in the order they came: what happened, the site, and why.
fn asked(log: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let lines = log.lines().filter(|line| !line.starts_with("started") && seen.insert(*line));
    lines.map(|line| list(line.splitn(3, '\t').map(text))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestProject;

    #[test]
    fn files_of_git_are_not_counted() {
        let test = TestProject::new();
        for name in ["a", "b/c", ".gitignore", ".git/HEAD", "sub/.git/objects/x", "sub/d"] {
            test.write(name, "x");
        }
        assert_eq!(count(&walk(&test.0.path).unwrap()), 4);
    }

    #[test]
    fn the_log_names_each_thing_once() {
        let log = "started\t-\t\nblocked\tb.example\tnot on the list\nallowed\ta.example\t\nblocked\tb.example\tnot on the list\n";
        assert_eq!(asked(log), [r#"["blocked","b.example","not on the list"]"#, r#"["allowed","a.example",""]"#]);
        assert!(asked("").is_empty());
    }
}
