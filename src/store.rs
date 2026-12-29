//! Removing what claude-box stored.

use std::fs;

use crate::engine::{Engine, base_file};
use crate::folder::Project;
use crate::names::Names;
use crate::{About, Result, say, stop};

/// Deletes Claude's chat history for one project.
pub fn forget(engine: &Engine, project: &Project) -> Result<()> {
    let exists = engine.ask(["volume", "inspect", &project.volume]).is_some();
    if exists && engine.ask(["volume", "rm", &project.volume]).is_none() {
        return stop("Is Claude still running in this folder? Stop it first.");
    }
    if project.data.exists() {
        fs::remove_dir_all(&project.data).about(project.data.display())?;
    }
    say(
        "Deleted. Anthropic's own copy follows your privacy settings: https://claude.ai/settings/data-privacy-controls",
    );
    Ok(())
}

pub fn uninstall(engine: &Engine, names: &Names) -> Result<()> {
    let owner = format!("label=claude-box.owner={}", names.prefix);
    for id in engine.ask(["ps", "-aq", "--filter", &owner]).unwrap_or_default().lines() {
        engine.ask(["rm", "-f", id]);
    }
    let start = format!("{}-", names.prefix);
    let mut kept = Vec::new();
    for volume in engine.ask(["volume", "ls", "-q"]).unwrap_or_default().lines() {
        if volume.starts_with(&start) && engine.ask(["volume", "rm", volume]).is_none() {
            kept.push(volume.to_string());
        }
    }
    if !kept.is_empty() {
        return stop(format!("Couldn't delete these chat histories, so nothing else was removed: {}", kept.join(" ")));
    }
    engine.ask(["image", "rm", "-f", &names.image]);
    if let Ok(base) = fs::read_to_string(base_file(names)) {
        engine.ask(["image", "rm", &base]);
    }

    let link = names.home.join(".local/bin/claude-box");
    if fs::read_link(&link).is_ok_and(|to| to.starts_with(&names.data)) {
        fs::remove_file(&link).about(link.display())?;
    }
    for folder in [&names.config, &names.data] {
        if folder.exists() {
            fs::remove_dir_all(folder).about(folder.display())?;
        }
    }
    say("Removed. Your projects weren't touched.");
    say("The sign-in token still exists at Anthropic until you end it: https://claude.ai/settings/claude-code");
    if !engine.is_podman() {
        say("Docker may keep some build files. To clear those of all your projects: docker builder prune");
    }
    Ok(())
}
