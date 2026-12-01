use std::time::Duration;

use crate::db::now_millis;
use crate::error::{ApiError as AppError, ApiResult as AppResult};
use crate::state::ServerState as AppState;
use crate::workspace::extract::{self, Extracted};
use crate::workspace::files::format_size;
use crate::workspace::models::attachment::AttachmentDto;
use crate::workspace::repositories::attachments;

const PENDING_LIFETIME_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_NAME_CHARS: usize = 200;
const EXTRACTION_TIMEOUT: Duration = Duration::from_secs(90);

pub fn clean_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    if cleaned.is_empty() {
        "file".to_string()
    } else {
        cleaned
    }
}

async fn extract_contents(state: &AppState, name: &str, bytes: Vec<u8>) -> AppResult<Extracted> {
    let permit = state
        .extractions
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| {
            AppError::Unavailable("Solis is busy reading other files. Try again shortly.".into())
        })?;
    let limits = state.config.attachments;
    let owned_name = name.to_string();
    let job = tokio::task::spawn_blocking(move || {
        let result = extract::extract(&owned_name, bytes, &limits);
        drop(permit);
        result
    });
    match tokio::time::timeout(EXTRACTION_TIMEOUT, job).await {
        Ok(Ok(Ok(extracted))) => Ok(extracted),
        Ok(Ok(Err(reason))) => Err(AppError::Validation(reason)),
        Ok(Err(_)) => Err(AppError::Validation(
            "This file couldn't be read. It may be damaged.".into(),
        )),
        Err(_) => Err(AppError::Validation(
            "This file took too long to read. Try a smaller file or split it up.".into(),
        )),
    }
}

pub async fn upload(
    state: &AppState,
    user_id: &str,
    name: &str,
    bytes: Vec<u8>,
) -> AppResult<AttachmentDto> {
    let name = clean_name(name);
    let limit = state.config.attachments.upload_bytes;
    if bytes.len() as u64 > limit {
        return Err(AppError::Validation(format!(
            "This file is {}. Files can be up to {}.",
            format_size(bytes.len() as i64),
            format_size(limit as i64)
        )));
    }
    let size = bytes.len() as i64;
    let extracted = extract_contents(state, &name, bytes).await?;
    attachments::insert_pending(
        &state.db,
        user_id,
        &name,
        size,
        extracted.language,
        &extracted.content,
    )
    .await
}

pub async fn discard(state: &AppState, user_id: &str, id: &str) -> AppResult<()> {
    if !attachments::discard_pending(&state.db, user_id, id).await? {
        return Err(AppError::NotFound("That file was already removed.".into()));
    }
    Ok(())
}

pub async fn purge_stale(state: &AppState) -> AppResult<()> {
    attachments::purge_stale_pending(&state.db, now_millis() - PENDING_LIFETIME_MS).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_paths_from_names() {
        assert_eq!(clean_name("C:\\Users\\me\\notes.txt"), "notes.txt");
        assert_eq!(clean_name("../../etc/passwd"), "passwd");
        assert_eq!(clean_name("  "), "file");
    }
}
