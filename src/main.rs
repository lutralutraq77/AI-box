//! ai-box: runs Claude Code in a closed container that sees only the folder you start it in.
//!
//! One program with three jobs. On your server it is the command. In a container of its own it is
//! the network guard (`guard`). In Claude's container it checks that the box is closed (`entry`).

mod engine;
mod entry;
mod folder;
mod git;
mod guard;
mod json;
mod names;
mod program;
mod screen;
mod secrets;
mod session;
mod sha256;
mod sites;
mod store;
mod sys;
#[cfg(test)]
mod testing;
mod tls;
mod tools;
mod walk;

use std::ffi::OsString;
use std::fmt::Display;
use std::io::{IsTerminal, Write};
use std::process::ExitCode;

use folder::Project;
use names::Names;

/// Why the program stops: the exit code, and what to tell the user (nothing if they know already).
#[derive(Debug)]
pub struct Stop {
    pub code: u8,
    pub text: String,
}

pub type Result<T> = std::result::Result<T, Stop>;

pub fn stop<T>(text: impl Into<String>) -> Result<T> {
    Err(Stop { code: 1, text: text.into() })
}

impl From<std::io::Error> for Stop {
    fn from(error: std::io::Error) -> Self {
        Stop { code: 1, text: error.to_string() }
    }
}

/// Says what went wrong with which file.
pub trait About<T> {
    fn about(self, what: impl Display) -> Result<T>;
}

impl<T> About<T> for std::io::Result<T> {
    fn about(self, what: impl Display) -> Result<T> {
        self.map_err(|error| Stop { code: 1, text: format!("{what}: {error}") })
    }
}

pub fn say(text: impl Display) {
    // Nobody may be listening any more, when the connection to the server is gone
    let _ = writeln!(std::io::stderr(), "ai-box: {text}");
}

const USAGE: &str = "\
ai-box runs Claude Code in a closed container that sees only the folder you start it in.

  ai-box                  start Claude in this folder
  ai-box -p \"question\"    anything that starts with - goes to Claude itself
  ai-box shell            look around in the box yourself
  ai-box allow [site]     let this project reach a site, such as github.com or *.example.com
                              (without a site: show the list)
  ai-box block <site>     take a site off this project's list again
  ai-box log              the sites this project's last session asked for
  ai-box login            sign in again
  ai-box update           get the newest Claude Code
  ai-box tools [names]    add a browser, other languages or any Debian package to the box
                              (without a name: show the list; none: take them all out)
  ai-box forget           delete Claude's chat history for this project
  ai-box uninstall        remove ai-box and everything it stored
  ai-box program          what other programs ask, such as a page that shows your boxes
";

/// Asks for a clear yes before something is deleted.
fn sure(question: &str, given: Option<&str>) -> Result<()> {
    if given == Some("--yes") {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        return stop("Add --yes to do this without a question.");
    }
    eprint!("{question} Type yes: ");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if answer.trim() == "yes" { Ok(()) } else { stop("Nothing was changed.") }
}

fn run(args: Vec<OsString>) -> Result<u8> {
    let first = args.first().map(|arg| arg.to_string_lossy().into_owned()).unwrap_or_default();
    let second = args.get(1).map(|arg| arg.to_string_lossy().into_owned());
    match first.as_str() {
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            return Ok(0);
        }
        "guard" => return guard::main(&args[1..]),
        "entry" => return entry::main(&args[1..]),
        "forward" => return entry::forward(),
        _ => {}
    }

    let names = Names::new()?;
    sys::private_files();
    match first.as_str() {
        "program" => return program::run(&names, second.as_deref(), args.get(2).and_then(|arg| arg.to_str())),
        "shell" => return session::start(&names, &Project::here(&names)?, "bash", &[]),
        "allow" => sites::allow(&Project::here(&names)?, second.as_deref())?,
        "block" => sites::block(&Project::here(&names)?, second.as_deref())?,
        "log" => session::show_log(&Project::here(&names)?)?,
        "login" => session::login(&names, &engine::find(&names)?)?,
        "update" => engine::find(&names)?.update(&names)?,
        "tools" => {
            let words: Vec<String> = args[1..].iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
            tools::command(&names, || engine::find(&names), &words)?;
        }
        "forget" => {
            let project = Project::here(&names)?;
            let engine = engine::find(&names)?;
            let question =
                format!("Delete Claude's chat history for {}? The project itself stays.", project.path.display());
            sure(&question, second.as_deref())?;
            store::forget(&engine, &project)?;
        }
        "uninstall" => {
            let engine = engine::find(&names)?;
            sure("Remove ai-box, its sign-in and all of its chat histories? Your projects stay.", second.as_deref())?;
            store::uninstall(&engine, &names)?;
        }
        other if other.is_empty() || other.starts_with('-') => {
            return session::start(&names, &Project::here(&names)?, "claude", &args);
        }
        other => {
            eprint!("{USAGE}");
            return stop(format!("Unknown command: {}", other.escape_debug()));
        }
    }
    Ok(0)
}

fn main() -> ExitCode {
    match run(std::env::args_os().skip(1).collect()) {
        Ok(code) => ExitCode::from(code),
        Err(Stop { code, text }) => {
            if !text.is_empty() {
                say(text);
            }
            ExitCode::from(code)
        }
    }
}
