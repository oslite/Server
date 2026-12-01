use crate::error::{ApiError, ApiResult};

pub const PASSWORD_MIN_LENGTH: usize = 8;
pub const PASSWORD_MAX_LENGTH: usize = 128;

pub fn normalize_email(email: &str) -> ApiResult<String> {
    let email = email.trim().to_lowercase();
    if email.is_empty() {
        return Err(ApiError::Validation("Enter your email address.".into()));
    }
    if email.len() > 254 || !is_valid_email(&email) {
        return Err(ApiError::Validation("Enter a valid email address.".into()));
    }
    Ok(email)
}

fn is_valid_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    if local.is_empty() || local.len() > 64 || domain.contains('@') {
        return false;
    }
    if email
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_alphanumeric() || c == '-')
        })
}

pub fn validate_password(password: &str) -> ApiResult<()> {
    let length = password.chars().count();
    if length < PASSWORD_MIN_LENGTH {
        return Err(ApiError::Validation(format!(
            "Password must be at least {PASSWORD_MIN_LENGTH} characters."
        )));
    }
    if length > PASSWORD_MAX_LENGTH {
        return Err(ApiError::Validation(format!(
            "Password must be at most {PASSWORD_MAX_LENGTH} characters."
        )));
    }
    let has_letter = password.chars().any(char::is_alphabetic);
    let has_digit = password.chars().any(|c| c.is_ascii_digit());
    if !has_letter || !has_digit {
        return Err(ApiError::Validation(
            "Password must include at least one letter and one number.".into(),
        ));
    }
    Ok(())
}

pub fn validate_display_name(name: &str) -> ApiResult<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err(ApiError::Validation("Enter your name.".into()));
    }
    if name.chars().count() > 60 {
        return Err(ApiError::Validation(
            "Name must be 60 characters or fewer.".into(),
        ));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_inputs() {
        assert_eq!(
            normalize_email(" Kao@Example.com ").unwrap(),
            "kao@example.com"
        );
        assert!(normalize_email("nope").is_err());
        assert!(validate_password("short1").is_err());
        assert!(validate_password("longenough1").is_ok());
        assert_eq!(validate_display_name("  Kao   Lee ").unwrap(), "Kao Lee");
    }
}
