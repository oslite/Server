pub enum Event<'a> {
    Open {
        name: &'a str,
        attributes: &'a str,
        empty: bool,
    },
    Close(&'a str),
    Text(&'a str),
}

pub struct Events<'a> {
    rest: &'a str,
}

pub fn events(xml: &str) -> Events<'_> {
    Events { rest: xml }
}

impl<'a> Iterator for Events<'a> {
    type Item = Event<'a>;

    fn next(&mut self) -> Option<Event<'a>> {
        loop {
            if self.rest.is_empty() {
                return None;
            }
            if !self.rest.starts_with('<') {
                let end = self.rest.find('<').unwrap_or(self.rest.len());
                let (text, rest) = self.rest.split_at(end);
                self.rest = rest;
                return Some(Event::Text(text));
            }
            for (start, finish) in [
                ("<!--", "-->"),
                ("<![CDATA[", "]]>"),
                ("<?", "?>"),
                ("<!", ">"),
            ] {
                if let Some(after) = self.rest.strip_prefix(start) {
                    let end = after
                        .find(finish)
                        .map_or(after.len(), |index| index + finish.len());
                    if start == "<![CDATA[" {
                        let text = &after[..end.saturating_sub(finish.len()).min(after.len())];
                        self.rest = &after[end..];
                        return Some(Event::Text(text));
                    }
                    self.rest = &after[end..];
                    break;
                }
            }
            if !self.rest.starts_with('<')
                || self.rest.starts_with("<!")
                || self.rest.starts_with("<?")
            {
                continue;
            }
            let end = match self.rest.find('>') {
                Some(end) => end,
                None => {
                    self.rest = "";
                    return None;
                }
            };
            let tag = &self.rest[1..end];
            self.rest = &self.rest[end + 1..];
            if let Some(name) = tag.strip_prefix('/') {
                return Some(Event::Close(name.trim()));
            }
            let empty = tag.ends_with('/');
            let tag = tag.trim_end_matches('/');
            let split = tag.find(char::is_whitespace).unwrap_or(tag.len());
            return Some(Event::Open {
                name: &tag[..split],
                attributes: &tag[split..],
                empty,
            });
        }
    }
}

pub fn attribute<'a>(attributes: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = attributes;
    while let Some(index) = rest.find(name) {
        let before = rest[..index].chars().last();
        let after = &rest[index + name.len()..];
        rest = after;
        if before.is_some_and(|c| !c.is_whitespace()) {
            continue;
        }
        let Some(value) = after.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next()?;
        if quote != '"' && quote != '\'' {
            continue;
        }
        let value = &value[1..];
        return value.find(quote).map(|end| &value[..end]);
    }
    None
}

pub fn decode(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        rest = &rest[index..];
        let Some(end) = rest.find(';').filter(|end| *end <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    entity
                        .strip_prefix('#')
                        .and_then(|digits| digits.parse().ok())
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(character) => {
                out.push(character);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_tags_text_and_cdata() {
        let xml = r#"<?xml version="1.0"?><!-- c --><w:p a="1"><w:t xml:space="preserve">Hi &amp; bye</w:t><w:br/><![CDATA[<raw>]]></w:p>"#;
        let mut seen = Vec::new();
        for event in events(xml) {
            seen.push(match event {
                Event::Open { name, empty, .. } => format!("open {name} {empty}"),
                Event::Close(name) => format!("close {name}"),
                Event::Text(text) => format!("text {text}"),
            });
        }
        assert_eq!(
            seen,
            [
                "open w:p false",
                "open w:t false",
                "text Hi &amp; bye",
                "close w:t",
                "open w:br true",
                "text <raw>",
                "close w:p"
            ]
        );
    }

    #[test]
    fn reads_attributes() {
        assert_eq!(attribute(r#" r="A1" t="s""#, "t"), Some("s"));
        assert_eq!(attribute(r#" r="A1" t="s""#, "r"), Some("A1"));
        assert_eq!(attribute(r#" name='Sheet 1'"#, "name"), Some("Sheet 1"));
        assert_eq!(attribute(r#" rt="x""#, "t"), None);
    }

    #[test]
    fn decodes_entities() {
        let mut out = String::new();
        decode("a &lt;b&gt; &#65;&#x42; &unknown; & done", &mut out);
        assert_eq!(out, "a <b> AB &unknown; & done");
    }
}
