//! Finds the files in a project that hold secrets, so that they can be covered.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::walk::{Entry, read_small, show};
use crate::{About, Result, sys};

/// Endings of examples and public keys, which hold no secret.
const HARMLESS: [&[u8]; 4] = [b".example", b".sample", b".template", b".pub"];
const STARTS: [&[u8]; 5] = [b".env", b"id_rsa", b"id_dsa", b"id_ecdsa", b"id_ed25519"];
const ENDS: [&[u8]; 5] = [b".env", b".p12", b".pfx", b".kdbx", b".ppk"];
const WHOLE: [&[u8]; 3] = [b".netrc", b".pypirc", b".git-credentials"];

fn secret_by_name(name: &[u8]) -> bool {
    !HARMLESS.iter().any(|end| name.ends_with(end))
        && (STARTS.iter().any(|start| name.starts_with(start))
            || ENDS.iter().any(|end| name.ends_with(end))
            || WHOLE.contains(&name))
}

/// These are also used for public certificates and plain settings, so what is in them decides.
fn may_be_secret(name: &[u8]) -> bool {
    name.ends_with(b".pem") || name.ends_with(b".key") || name == b".npmrc"
}

fn holds_secret(text: &[u8]) -> bool {
    let has = |word: &[u8]| text.windows(word.len()).any(|part| part == word);
    has(b"PRIVATE KEY") || has(b"_authToken") || has(b"_password") || has_auth_setting(text)
}

/// `_auth`, then perhaps spaces, then `=`
fn has_auth_setting(text: &[u8]) -> bool {
    let word = b"_auth";
    text.windows(word.len())
        .enumerate()
        .any(|(at, part)| part == word && text[at + word.len()..].iter().find(|byte| **byte != b' ') == Some(&b'='))
}

pub fn find(project: &Path, entries: &[Entry]) -> Result<BTreeSet<PathBuf>> {
    let mut found = BTreeSet::new();
    for entry in entries {
        if !entry.kind.is_file() && !entry.kind.is_symlink() {
            continue;
        }
        // Through a link: what it leads to is what needs a cover
        let Ok(target) = entry.path.canonicalize() else { continue };
        let Ok(data) = fs::metadata(&target) else { continue };
        if !data.is_file() || !target.starts_with(project) {
            continue;
        }
        let secret = if secret_by_name(entry.name()) {
            true
        } else if !sys::can_read(&target) {
            // Closed to reading, but Claude has your user number, so it could open it
            data.uid() == sys::user()
        } else {
            // One that is too large to look through is covered to be sure
            may_be_secret(entry.name())
                && read_small(&target).about(show(&target))?.is_none_or(|content| holds_secret(&content))
        };
        if secret {
            found.insert(target);
        }
    }
    Ok(found)
}

/// The numbers that Linux has for these files. They change when a file is replaced by a new one.
pub fn numbers(files: &BTreeSet<PathBuf>) -> Vec<Option<(u64, u64)>> {
    files.iter().map(|file| fs::symlink_metadata(file).ok().map(|data| (data.dev(), data.ino()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestProject;
    use crate::walk::walk;
    use std::os::unix::fs::symlink;

    #[test]
    fn names_of_secrets() {
        for name in [
            ".env",
            ".env.local",
            ".envrc",
            "prod.env",
            "id_rsa",
            "id_ed25519",
            "id_ecdsa_sk",
            "id_dsa",
            "a.p12",
            "a.pfx",
            "a.kdbx",
            "a.ppk",
            ".netrc",
            ".pypirc",
            ".git-credentials",
        ] {
            assert!(secret_by_name(name.as_bytes()), "{name}");
        }
        for name in [
            ".env.example",
            ".env.sample",
            ".env.template",
            "id_rsa.pub",
            "environment",
            "env",
            "main.rs",
            "a.pem",
            "netrc",
        ] {
            assert!(!secret_by_name(name.as_bytes()), "{name}");
        }
        for (name, expected) in
            [("a.pem", true), ("a.key", true), (".npmrc", true), ("a.keys", false), ("npmrc", false)]
        {
            assert_eq!(may_be_secret(name.as_bytes()), expected, "{name}");
        }
    }

    #[test]
    fn contents_of_secrets() {
        for text in [
            "-----BEGIN PRIVATE KEY-----",
            "x\n-----BEGIN RSA PRIVATE KEY-----",
            "//r/:_authToken=x",
            "_auth = x",
            "a\n_auth=x",
            "//r/:_password=x",
        ] {
            assert!(holds_secret(text.as_bytes()), "{text}");
        }
        for text in ["", "-----BEGIN CERTIFICATE-----", "registry=https://r", "always_auth", "_authority = x", "_aut"] {
            assert!(!holds_secret(text.as_bytes()), "{text}");
        }
    }

    #[test]
    fn finds_files_with_secrets() {
        let test = TestProject::new();
        let key = "-----BEGIN PRIVATE KEY-----";
        for (name, text) in [
            (".env", "x"),
            ("deep/down/prod.env", "x"),
            ("tls/server.key", key),
            ("tls/ca.pem", "-----BEGIN CERTIFICATE-----"),
            ("about-keys.md", key),
            (".env.d/settings", "x"),
            ("real", "x"),
            ("main.rs", "x"),
        ] {
            test.write(name, text);
        }
        symlink("real", test.path("link.env")).unwrap();
        symlink("nowhere", test.path("broken.env")).unwrap();
        // Outside the project there is nothing to cover: the box doesn't have it
        fs::write(test.0.data.join("outside"), "x").unwrap();
        symlink(test.0.data.join("outside"), test.path("outside.env")).unwrap();

        let find = || find(&test.0.path, &walk(&test.0.path).unwrap()).unwrap();
        let expected = [".env", "deep/down/prod.env", "real", "tls/server.key"].map(|name| test.path(name));
        assert_eq!(find(), BTreeSet::from(expected));
    }

    #[test]
    fn a_replaced_file_has_another_number() {
        let test = TestProject::new();
        test.write(".env", "x");
        let files = BTreeSet::from([test.path(".env"), test.path("gone")]);
        let before = numbers(&files);
        let data = fs::metadata(test.path(".env")).unwrap();
        assert_eq!(before, [Some((data.dev(), data.ino())), None]);
        test.write(".env", "changed in place");
        assert_eq!(numbers(&files), before);
        test.write("new", "x");
        fs::rename(test.path("new"), test.path(".env")).unwrap();
        assert_ne!(numbers(&files), before);
    }
}
