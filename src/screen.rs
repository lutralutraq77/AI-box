//! Reads what Claude's own sign-in draws on a terminal: the address to open, and the token.

const PLACES: [&str; 3] = ["https://claude.ai/", "https://claude.com/", "https://platform.claude.com/"];
const TOKEN: &str = "sk-ant-oat";

/// Whether this can be a long-lived token from `claude setup-token`.
pub fn is_token(text: &str) -> bool {
    text.strip_prefix(TOKEN)
        .is_some_and(|rest| rest.len() >= 20 && rest.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c)))
}

/// Whether this can be the code that Claude's page gives.
pub fn is_code(text: &str) -> bool {
    (6..=1000).contains(&text.len()) && text.chars().all(|c| c.is_ascii_alphanumeric() || "_-#.~".contains(c))
}

/// The address of Claude's sign-in page, once it is there as a whole.
pub fn link(shown: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(shown);
    text.match_indices("https://").find_map(|(at, _)| {
        let rest = &text[at..];
        // Something has to come behind it, or the end may still be on its way
        let end = rest.find(|c: char| !c.is_ascii_graphic())?;
        let link = &rest[..end];
        (PLACES.iter().any(|place| link.starts_with(place)) && link.contains("oauth")).then(|| link.to_string())
    })
}

/// Whether Claude's program says "OAuth error". Codes for colours and places can stand between the words.
pub fn refused(shown: &[u8]) -> bool {
    let text = String::from_utf8_lossy(shown);
    text.match_indices("OAuth").any(|(at, word)| {
        let next: String = text[at + word.len()..].chars().take(24).collect();
        next.contains("error")
    })
}

/// The last token on the screen.
pub fn token(shown: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(shown);
    text.rmatch_indices(TOKEN).find_map(|(at, _)| {
        let rest = &text[at..];
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && !"_-".contains(c)).unwrap_or(rest.len());
        is_token(&rest[..end]).then(|| rest[..end].to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        assert!(is_token(&format!("sk-ant-oat01-{}", "aB3_-".repeat(10))));
        for text in [
            "",
            "sk-ant-oat01-short",
            "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "sk-ant-oat01-aaaaaaaaaaaaaaaaaaa$a",
        ] {
            assert!(!is_token(text), "{text}");
        }
    }

    #[test]
    fn codes() {
        for code in ["abcdef", "aB3_-#x.y~z"] {
            assert!(is_code(code), "{code}");
        }
        for code in ["", "abcde", "abc def", "abcdef\u{1b}", "abcdef\n", &"a".repeat(1001)] {
            assert!(!is_code(code), "{code}");
        }
    }

    #[test]
    fn the_address_is_found_between_the_colours() {
        let shown = "\u{1b}[2Gsee https://example.com/oauth x\u{1b}]8;id=1;https://claude.ai/oauth/authorize?code=true&a=b\u{7}\u{1b}[2mhttps";
        assert_eq!(link(shown.as_bytes()).unwrap(), "https://claude.ai/oauth/authorize?code=true&a=b");
        assert!(!refused(shown.as_bytes()) && refused("× \u{1b}[31mOAuth\u{1b}[9Gerror:".as_bytes()));
        for shown in
            ["https://claude.ai/oauth/authorize?co", "https://claude.ai.example/oauth ", "https://claude.ai/settings "]
        {
            assert_eq!(link(shown.as_bytes()), None, "{shown}");
        }
    }

    #[test]
    fn the_token_is_found_between_the_colours() {
        let good = format!("{TOKEN}01-{}", "aB3_-".repeat(10));
        let shown = format!("\u{1b}[33m{TOKEN}01-old\u{1b}[0m\r\n\u{1b}[33m{good}\u{1b}[39m\r\nStore it");
        assert_eq!(token(shown.as_bytes()).as_deref(), Some(good.as_str()));
        assert_eq!(token(good.as_bytes()).as_deref(), Some(good.as_str()));
        assert_eq!(token(b"OAuth error"), None);
        assert!(!refused(b"errorOAuth token"));
        // What it says when all went well
        assert!(!refused(format!("Your OAuth token (valid for 1 year):\r\n{good}\r\nerror").as_bytes()));
    }
}
