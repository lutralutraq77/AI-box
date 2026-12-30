//! A few lines of JSON, for the programs that ask ai-box something.

/// A text in quotes.
pub fn text(text: &str) -> String {
    let mut out = String::from("\"");
    for letter in text.chars() {
        match letter {
            '"' | '\\' => out.extend(['\\', letter]),
            letter if letter.is_control() => out.push_str(&format!("\\u{:04x}", letter as u32)),
            letter => out.push(letter),
        }
    }
    out.push('"');
    out
}

pub fn list(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
}

/// Names that are plain words, and values that are JSON already.
pub fn object(fields: &[(&str, String)]) -> String {
    let fields: Vec<String> = fields.iter().map(|(name, value)| format!("\"{name}\":{value}")).collect();
    format!("{{{}}}", fields.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_written_by_the_rules() {
        assert_eq!(text("a \"b\" c\\d"), r#""a \"b\" c\\d""#);
        assert_eq!(text("\n\u{1b}ü"), "\"\\u000a\\u001bü\"");
        assert_eq!(list([]), "[]");
        assert_eq!(object(&[("a", list([text("x"), text("y")])), ("b", "1".into())]), r#"{"a":["x","y"],"b":1}"#);
    }
}
