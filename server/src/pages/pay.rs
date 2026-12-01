use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};

const INDEX: &str = include_str!("pay/index.html");
const SCRIPT: &str = include_str!("pay/pay.js");
const STYLES: &str = include_str!("pay/pay.css");

const DESKTOP_ORIGINS: &[&str] = &[
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
];

pub const PAGE: &str = "/pay";

pub fn is_pay_path(path: &str) -> bool {
    path == PAGE || path == "/pay/pay.js" || path == "/pay/pay.css"
}

pub fn respond(path: &str) -> Response {
    match path {
        "/pay/pay.js" => {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8")], SCRIPT).into_response()
        }
        "/pay/pay.css" => ([(CONTENT_TYPE, "text/css; charset=utf-8")], STYLES).into_response(),
        _ => ([(CONTENT_TYPE, "text/html; charset=utf-8")], INDEX).into_response(),
    }
}

fn origin_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host_end = rest.find('/').unwrap_or(rest.len());
    &url[..url.len() - rest.len() + host_end]
}

pub fn parent_allowed(origin: &str, public_url: &str) -> bool {
    origin == origin_of(public_url) || DESKTOP_ORIGINS.contains(&origin)
}

fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

pub fn checkout_url(public_url: &str, secret: &str, key: &str, parent: &str) -> String {
    format!(
        "{}{PAGE}#secret={}&key={}&parent={}",
        origin_of(public_url),
        encode(secret),
        encode(key),
        encode(parent)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_only_known_parents() {
        let public = "https://solis.example.com";
        assert!(parent_allowed("https://solis.example.com", public));
        assert!(parent_allowed("tauri://localhost", public));
        assert!(parent_allowed("http://tauri.localhost", public));
        assert!(!parent_allowed("https://evil.example.com", public));
        assert!(!parent_allowed(
            "https://solis.example.com.evil.com",
            public
        ));
        assert!(!parent_allowed("", public));
    }

    #[test]
    fn builds_checkout_urls() {
        assert_eq!(
            checkout_url(
                "https://solis.example.com/",
                "cs_test_a1_secret_b2",
                "pk_test_c3",
                "tauri://localhost"
            ),
            "https://solis.example.com/pay#secret=cs_test_a1_secret_b2&key=pk_test_c3&parent=tauri%3A%2F%2Flocalhost"
        );
        assert_eq!(origin_of("http://127.0.0.1:8787"), "http://127.0.0.1:8787");
    }
}
