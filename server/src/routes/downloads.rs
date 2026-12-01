use std::time::{Duration, Instant};

use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::ApiResult;
use crate::state::SharedState;

const CACHE_TTL: Duration = Duration::from_secs(10 * 60);
const RETRY_TTL: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    published_at: Option<String>,
    html_url: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Platform {
    Windows,
    MacAppleSilicon,
    MacIntel,
    LinuxAppImage,
    LinuxDeb,
}

impl Platform {
    fn id(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::MacAppleSilicon => "macos-arm64",
            Self::MacIntel => "macos-x64",
            Self::LinuxAppImage => "linux-appimage",
            Self::LinuxDeb => "linux-deb",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::MacAppleSilicon => "macOS (Apple silicon)",
            Self::MacIntel => "macOS (Intel)",
            Self::LinuxAppImage => "Linux (AppImage)",
            Self::LinuxDeb => "Linux (.deb)",
        }
    }
}

fn classify(name: &str) -> Option<(Platform, u8)> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".sig") || lower.ends_with(".json") || lower.ends_with(".tar.gz") {
        return None;
    }
    if lower.ends_with("-setup.exe") {
        return Some((Platform::Windows, 0));
    }
    if lower.ends_with(".msi") {
        return Some((Platform::Windows, 1));
    }
    if lower.ends_with(".dmg") {
        let intel = lower.contains("x64") || lower.contains("x86_64") || lower.contains("intel");
        return Some((
            if intel {
                Platform::MacIntel
            } else {
                Platform::MacAppleSilicon
            },
            0,
        ));
    }
    if lower.ends_with(".appimage") {
        return Some((Platform::LinuxAppImage, 0));
    }
    if lower.ends_with(".deb") {
        return Some((Platform::LinuxDeb, 0));
    }
    None
}

fn summarize(release: &Release) -> Value {
    let mut chosen: Vec<(Platform, u8, &ReleaseAsset)> = Vec::new();
    for asset in &release.assets {
        let Some((platform, rank)) = classify(&asset.name) else {
            continue;
        };
        match chosen
            .iter_mut()
            .find(|(existing, ..)| *existing == platform)
        {
            Some(entry) if rank < entry.1 => *entry = (platform, rank, asset),
            Some(_) => {}
            None => chosen.push((platform, rank, asset)),
        }
    }
    chosen.sort_by_key(|(platform, ..)| *platform as u8);
    json!({
        "available": !chosen.is_empty(),
        "version": release.tag_name.trim_start_matches('v'),
        "publishedAt": release.published_at,
        "releaseUrl": release.html_url,
        "files": chosen.iter().map(|(platform, _, asset)| json!({
            "platform": platform.id(),
            "label": platform.label(),
            "fileName": asset.name,
            "size": asset.size,
            "url": asset.browser_download_url,
        })).collect::<Vec<_>>(),
    })
}

fn unavailable() -> Value {
    json!({ "available": false, "version": null, "publishedAt": null, "releaseUrl": null, "files": [] })
}

async fn fetch(state: &SharedState, repo: &str) -> Option<Value> {
    let response = state
        .http
        .get(format!(
            "https://api.github.com/repos/{repo}/releases/latest"
        ))
        .header("accept", "application/vnd.github+json")
        .header("user-agent", "solis-server")
        .header("x-github-api-version", "2022-11-28")
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        tracing::warn!(
            "GitHub release lookup for {repo} returned {}",
            response.status()
        );
        return None;
    }
    let release: Release = response.json().await.ok()?;
    Some(summarize(&release))
}

pub async fn latest(State(state): State<SharedState>) -> ApiResult<Json<Value>> {
    let Some(repo) = state.config.download_repo.clone() else {
        return Ok(Json(unavailable()));
    };
    let mut cache = state.downloads.lock().await;
    if let Some((value, loaded)) = cache.as_ref() {
        let ttl = if value["available"].as_bool() == Some(true) {
            CACHE_TTL
        } else {
            RETRY_TTL
        };
        if loaded.elapsed() < ttl {
            return Ok(Json(value.clone()));
        }
    }
    let value = match fetch(&state, &repo).await {
        Some(value) => value,
        None => match cache.as_ref() {
            Some((previous, _)) if previous["available"].as_bool() == Some(true) => {
                previous.clone()
            }
            _ => unavailable(),
        },
    };
    *cache = Some((value.clone(), Instant::now()));
    Ok(Json(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> ReleaseAsset {
        ReleaseAsset {
            name: name.into(),
            size: 10,
            browser_download_url: format!("https://github.com/o/r/releases/download/v1.0.0/{name}"),
        }
    }

    #[test]
    fn picks_one_installer_per_platform() {
        let release = Release {
            tag_name: "v1.2.0".into(),
            published_at: Some("2026-12-01T00:00:00Z".into()),
            html_url: "https://github.com/o/r/releases/tag/v1.2.0".into(),
            assets: vec![
                asset("Solis_1.2.0_x64_en-US.msi"),
                asset("Solis_1.2.0_x64-setup.exe"),
                asset("Solis_1.2.0_x64-setup.exe.sig"),
                asset("Solis_1.2.0_aarch64.dmg"),
                asset("Solis_1.2.0_x64.dmg"),
                asset("Solis_1.2.0_amd64.AppImage"),
                asset("Solis_1.2.0_amd64.deb"),
                asset("latest.json"),
                asset("Solis.app.tar.gz"),
            ],
        };
        let value = summarize(&release);
        let files = value["files"].as_array().unwrap();
        let names: Vec<&str> = files
            .iter()
            .map(|file| file["fileName"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "Solis_1.2.0_x64-setup.exe",
                "Solis_1.2.0_aarch64.dmg",
                "Solis_1.2.0_x64.dmg",
                "Solis_1.2.0_amd64.AppImage",
                "Solis_1.2.0_amd64.deb"
            ]
        );
        assert_eq!(value["version"], "1.2.0");
        assert_eq!(value["available"], true);
    }

    #[test]
    fn reports_nothing_without_installers() {
        let release = Release {
            tag_name: "v1.0.0".into(),
            published_at: None,
            html_url: "https://github.com/o/r/releases/tag/v1.0.0".into(),
            assets: vec![asset("notes.txt")],
        };
        assert_eq!(summarize(&release)["available"], false);
    }
}
