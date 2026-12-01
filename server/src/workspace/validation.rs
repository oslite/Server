use crate::error::{ApiError as AppError, ApiResult as AppResult};

pub fn required_text(value: &str, field: &str, max: usize) -> AppResult<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::Validation(format!("{field} is required.")));
    }
    optional_text(value, field, max)
}

pub fn optional_text(value: &str, field: &str, max: usize) -> AppResult<String> {
    let value = value.trim();
    if value.chars().count() > max {
        return Err(AppError::Validation(format!(
            "{field} must be {max} characters or fewer."
        )));
    }
    Ok(value.to_string())
}

const AVATAR_MAX_BYTES: usize = 400_000;
const AVATAR_PREFIXES: &[&str] = &[
    "data:image/png;base64,",
    "data:image/jpeg;base64,",
    "data:image/webp;base64,",
];

pub fn validate_avatar(value: &str) -> AppResult<String> {
    let invalid =
        || AppError::Validation("That image could not be used as a profile picture.".into());
    if value.len() > AVATAR_MAX_BYTES {
        return Err(AppError::Validation(
            "That image is too large. Choose a smaller picture.".into(),
        ));
    }
    let payload = AVATAR_PREFIXES
        .iter()
        .find_map(|prefix| value.strip_prefix(prefix))
        .ok_or_else(invalid)?;
    let well_formed = !payload.is_empty()
        && payload.len() % 4 == 0
        && payload
            .trim_end_matches('=')
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
        && payload.len() - payload.trim_end_matches('=').len() <= 2;
    if !well_formed {
        return Err(invalid());
    }
    Ok(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_avatar_data_urls() {
        assert!(validate_avatar("data:image/png;base64,iVBORw0KGgo=").is_ok());
        assert!(validate_avatar("data:image/webp;base64,UklGRg==").is_ok());
        assert!(validate_avatar("data:image/svg+xml;base64,PHN2Zz4=").is_err());
        assert!(validate_avatar("data:image/png;base64,not base64!").is_err());
        assert!(validate_avatar("data:image/png;base64,").is_err());
        assert!(validate_avatar("javascript:alert(1)").is_err());
        let oversized = format!("data:image/png;base64,{}", "A".repeat(AVATAR_MAX_BYTES));
        assert!(validate_avatar(&oversized).is_err());
    }
}
