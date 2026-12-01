pub fn truncate_chars(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_string();
    }
    let truncated: String = value.chars().take(limit.saturating_sub(1)).collect();
    format!("{}…", truncated.trim_end())
}

pub fn derive_title(message: &str) -> String {
    let first_line = message
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```"))
        .unwrap_or("New chat");
    let cleaned: String = first_line
        .trim_start_matches('#')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        return "New chat".to_string();
    }
    let mut title = truncate_chars(&cleaned, 48);
    if let Some(first) = title.get(0..1) {
        title = format!("{}{}", first.to_uppercase(), &title[1..]);
    }
    title
}

pub fn escape_like(query: &str) -> String {
    let mut escaped = String::with_capacity(query.len());
    for character in query.chars() {
        if matches!(character, '%' | '_' | '\\') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    format!("%{escaped}%")
}

pub fn snippet_around(content: &str, query: &str, radius: usize) -> String {
    let lower_content = content.to_lowercase();
    let lower_query = query.to_lowercase();
    let flattened = |value: &str| value.split_whitespace().collect::<Vec<_>>().join(" ");
    match lower_content.find(&lower_query) {
        Some(byte_index) if lower_content.len() == content.len() => {
            let start_char = content[..byte_index].chars().count();
            let skip = start_char.saturating_sub(radius);
            let take = radius * 2 + query.chars().count();
            let window: String = content.chars().skip(skip).take(take).collect();
            let prefix = if skip > 0 { "…" } else { "" };
            let suffix = if skip + take < content.chars().count() {
                "…"
            } else {
                ""
            };
            format!("{prefix}{}{suffix}", flattened(&window))
        }
        _ => truncate_chars(&flattened(content), radius * 2),
    }
}

pub fn sanitize_filename(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|character| {
            if character.is_alphanumeric() || matches!(character, ' ' | '-' | '_') {
                character
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('-').to_string();
    if trimmed.is_empty() {
        "Solis conversation".to_string()
    } else {
        truncate_chars(&trimmed, 60).replace('…', "")
    }
}
