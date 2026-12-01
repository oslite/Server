use std::path::Path;

pub const MAX_ATTACHMENT_BYTES: u64 = 8 * 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8192;

const LANGUAGES: &[(&str, &str)] = &[
    ("ts", "ts"),
    ("tsx", "tsx"),
    ("js", "js"),
    ("jsx", "jsx"),
    ("mjs", "js"),
    ("rs", "rust"),
    ("py", "python"),
    ("go", "go"),
    ("java", "java"),
    ("kt", "kotlin"),
    ("swift", "swift"),
    ("cs", "csharp"),
    ("cpp", "cpp"),
    ("cc", "cpp"),
    ("c", "c"),
    ("h", "c"),
    ("rb", "ruby"),
    ("php", "php"),
    ("lua", "lua"),
    ("luau", "lua"),
    ("sh", "bash"),
    ("ps1", "powershell"),
    ("json", "json"),
    ("yaml", "yaml"),
    ("yml", "yaml"),
    ("toml", "toml"),
    ("md", "markdown"),
    ("html", "html"),
    ("css", "css"),
    ("scss", "scss"),
    ("sql", "sql"),
    ("xml", "xml"),
    ("csv", "csv"),
    ("log", "text"),
    ("txt", "text"),
];

pub fn language_for(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    LANGUAGES
        .iter()
        .find(|(candidate, _)| *candidate == extension)
        .map(|(_, language)| *language)
        .unwrap_or("text")
}

pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(BINARY_SNIFF_BYTES).any(|byte| *byte == 0)
}

pub fn decode_text(bytes: Vec<u8>) -> String {
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    };
    text.strip_prefix('\u{feff}')
        .map(str::to_string)
        .unwrap_or(text)
}

pub fn format_size(bytes: i64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes.max(0) as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", bytes.max(0), UNITS[0])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_languages_and_binary_content() {
        assert_eq!(language_for(Path::new("main.RS")), "rust");
        assert_eq!(language_for(Path::new("notes")), "text");
        assert!(looks_binary(&[0x50, 0x4b, 0x00, 0x01]));
        assert!(!looks_binary(b"plain text"));
    }

    #[test]
    fn decodes_text_and_strips_bom() {
        assert_eq!(decode_text("\u{feff}hello".as_bytes().to_vec()), "hello");
        assert_eq!(decode_text(vec![0x68, 0xff, 0x69]), "h\u{fffd}i");
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(100 * 1024 * 1024), "100.0 MB");
    }
}
