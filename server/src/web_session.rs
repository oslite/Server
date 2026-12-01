use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};

pub const COOKIE_NAME: &str = "solis_session";
pub const WEB_HEADER: &str = "x-solis-web";
const REMEMBER_SECONDS: i64 = 30 * 24 * 60 * 60;

pub fn is_web(headers: &HeaderMap) -> bool {
    headers
        .get(WEB_HEADER)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == "1")
}

pub fn cookie_token(headers: &HeaderMap) -> Option<String> {
    if !is_web(headers) {
        return None;
    }
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE_NAME)
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty() && value.len() <= 128)
}

pub fn session_cookie(token: &str, remember: bool) -> HeaderValue {
    let lifetime = if remember {
        format!("; Max-Age={REMEMBER_SECONDS}")
    } else {
        String::new()
    };
    HeaderValue::from_str(&format!(
        "{COOKIE_NAME}={token}; Path=/; HttpOnly; Secure; SameSite=Lax{lifetime}"
    ))
    .expect("session tokens are url-safe")
}

pub fn clear_cookie() -> HeaderValue {
    HeaderValue::from_static("solis_session=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax")
}

pub fn with_cookie(response: impl IntoResponse, cookie: HeaderValue) -> Response {
    let mut response = response.into_response();
    response.headers_mut().append(SET_COOKIE, cookie);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_requires_the_web_header() {
        let mut headers = HeaderMap::new();
        headers.insert(COOKIE, HeaderValue::from_static("a=1; solis_session=tok"));
        assert_eq!(cookie_token(&headers), None);
        headers.insert(WEB_HEADER, HeaderValue::from_static("1"));
        assert_eq!(cookie_token(&headers).as_deref(), Some("tok"));
    }

    #[test]
    fn cookies_are_locked_down() {
        let remembered = session_cookie("t", true);
        let text = remembered.to_str().unwrap();
        assert!(
            text.contains("HttpOnly") && text.contains("Secure") && text.contains("SameSite=Lax")
        );
        assert!(text.contains("Max-Age="));
        assert!(!session_cookie("t", false)
            .to_str()
            .unwrap()
            .contains("Max-Age"));
    }
}
