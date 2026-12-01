use std::path::Path;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

use crate::db::now_millis;
use crate::error::{ApiError as AppError, ApiResult as AppResult};
use crate::state::ServerState as AppState;
use crate::workspace::files::{
    decode_text, format_size, language_for, looks_binary, MAX_ATTACHMENT_BYTES,
};
use crate::workspace::models::attachment::{AttachResult, RejectedFile};
use crate::workspace::repositories::attachments;

const PENDING_LIFETIME_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_NAME_CHARS: usize = 200;

pub struct UploadedFile {
    pub name: String,
    pub data_base64: String,
}

fn clean_name(name: &str) -> String {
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

fn read_upload(file: &UploadedFile) -> Result<(u64, String), String> {
    let estimated = (file.data_base64.len() as u64 / 4) * 3;
    if estimated > MAX_ATTACHMENT_BYTES + 3 {
        return Err(format!(
            "Files can be up to {}.",
            format_size(MAX_ATTACHMENT_BYTES as i64)
        ));
    }
    let bytes = STANDARD
        .decode(file.data_base64.trim())
        .map_err(|_| "This file couldn't be read.".to_string())?;
    if bytes.len() as u64 > MAX_ATTACHMENT_BYTES {
        return Err(format!(
            "This file is {}. Files can be up to {}.",
            format_size(bytes.len() as i64),
            format_size(MAX_ATTACHMENT_BYTES as i64)
        ));
    }
    if looks_binary(&bytes) {
        return Err(
            "Solis can read text, code and data files. This looks like a binary file.".to_string(),
        );
    }
    Ok((bytes.len() as u64, decode_text(bytes)))
}

pub async fn upload(
    state: &AppState,
    user_id: &str,
    files: Vec<UploadedFile>,
) -> AppResult<AttachResult> {
    let mut result = AttachResult {
        attachments: Vec::new(),
        rejected: Vec::new(),
    };
    for file in files {
        let name = clean_name(&file.name);
        match read_upload(&file) {
            Ok((size, content)) => {
                let attachment = attachments::insert_pending(
                    &state.db,
                    user_id,
                    &name,
                    size as i64,
                    language_for(Path::new(&name)),
                    &content,
                )
                .await?;
                result.attachments.push(attachment);
            }
            Err(reason) => result.rejected.push(RejectedFile { name, reason }),
        }
    }
    Ok(result)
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

    #[test]
    fn rejects_binary_and_bad_encoding() {
        let text = UploadedFile {
            name: "a.txt".into(),
            data_base64: STANDARD.encode("hello"),
        };
        assert_eq!(read_upload(&text).unwrap().1, "hello");
        let binary = UploadedFile {
            name: "a.bin".into(),
            data_base64: STANDARD.encode([0u8, 1, 2, 0, 0, 5]),
        };
        assert!(read_upload(&binary).is_err());
        let broken = UploadedFile {
            name: "a.txt".into(),
            data_base64: "***".into(),
        };
        assert!(read_upload(&broken).is_err());
    }
}
