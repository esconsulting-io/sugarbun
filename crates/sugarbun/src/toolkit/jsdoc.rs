//! The JSDoc block above a tool: body text and `@tag` lines.

/// One `@tag`, with its text (continuation lines kept, joined by `\n`) and
/// the 0-based line inside the comment where it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    pub text: String,
    pub line: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JsDoc {
    /// Text before the first tag, lines joined by `\n`, trimmed.
    pub body: String,
    pub tags: Vec<Tag>,
}

/// Parse the full comment text, `/** ... */` included.
pub fn parse(comment: &str) -> JsDoc {
    let inner = comment.strip_prefix("/**").unwrap_or(comment);
    let inner = inner.strip_suffix("*/").unwrap_or(inner);
    let mut doc = JsDoc::default();
    let mut body: Vec<&str> = Vec::new();
    for (i, raw) in inner.lines().enumerate() {
        let mut line = raw.trim_start();
        if let Some(rest) = line.strip_prefix('*') {
            line = rest.strip_prefix(' ').unwrap_or(rest);
        }
        let line = line.trim_end();
        if let Some(rest) = line.strip_prefix('@') {
            let (name, text) = match rest.find(char::is_whitespace) {
                Some(at) => (&rest[..at], rest[at..].trim()),
                None => (rest, ""),
            };
            doc.tags.push(Tag {
                name: name.to_string(),
                text: text.to_string(),
                line: i as u32,
            });
        } else if let Some(tag) = doc.tags.last_mut() {
            tag.text.push('\n');
            tag.text.push_str(line.trim());
        } else {
            body.push(line);
        }
    }
    doc.body = body.join("\n").trim().to_string();
    for t in &mut doc.tags {
        t.text = t.text.trim().to_string();
    }
    doc
}

/// `@param [{type}] name [-] description`, with `[name]` and
/// `[name=default]` for optional parameters. Returns (name, description).
pub fn param(text: &str) -> Option<(String, String)> {
    let mut rest = text.trim();
    if rest.starts_with('{') {
        let mut depth = 0usize;
        let mut end = None;
        for (i, c) in rest.char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = rest[end? + 1..].trim_start();
    }
    let (name, after) = if let Some(r) = rest.strip_prefix('[') {
        let close = r.find(']')?;
        let inside = &r[..close];
        (
            inside.split('=').next().unwrap_or("").trim(),
            &r[close + 1..],
        )
    } else {
        match rest.find(char::is_whitespace) {
            Some(at) => (&rest[..at], &rest[at..]),
            None => (rest, ""),
        }
    };
    if name.is_empty() {
        return None;
    }
    let desc = after.trim();
    let desc = desc.strip_prefix('-').map(str::trim).unwrap_or(desc);
    Some((name.to_string(), desc.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_and_tags() {
        let d = parse(
            "/**\n * Look up the weather.\n * Second line.\n *\n * @param city The city\n *   name, in English\n * @tags a, b\n * @requireApproval\n */",
        );
        assert_eq!(d.body, "Look up the weather.\nSecond line.");
        assert_eq!(d.tags.len(), 3);
        assert_eq!(d.tags[0].name, "param");
        assert_eq!(d.tags[0].text, "city The city\nname, in English");
        assert_eq!(d.tags[0].line, 4);
        assert_eq!(d.tags[2].text, "");
    }

    #[test]
    fn unterminated_comment_keeps_its_text() {
        let d = parse("/** Body\n * @name x");
        assert_eq!(d.body, "Body");
        assert_eq!(d.tags[0].text, "x");
    }

    #[test]
    fn one_line_comment() {
        let d = parse("/** Adds numbers. @name add */");
        assert_eq!(d.body, "Adds numbers. @name add");
        let d = parse("/** @name add */");
        assert_eq!(d.tags[0].text, "add");
    }

    #[test]
    fn param_forms() {
        let p = |s| param(s).unwrap();
        assert_eq!(p("city The city"), ("city".into(), "The city".into()));
        assert_eq!(
            p("{string} city - The city"),
            ("city".into(), "The city".into())
        );
        assert_eq!(p("{{a: string}} opts x"), ("opts".into(), "x".into()));
        assert_eq!(p("[units=metric] Units"), ("units".into(), "Units".into()));
        assert_eq!(p("[units]"), ("units".into(), "".into()));
        assert_eq!(param(""), None);
    }
}
