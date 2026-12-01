use std::collections::HashMap;
use std::sync::Mutex;

use tokio_util::sync::CancellationToken;

use crate::error::{ApiError as AppError, ApiResult as AppResult};

#[derive(Default)]
pub struct GenerationRegistry {
    active: Mutex<HashMap<String, CancellationToken>>,
}

impl GenerationRegistry {
    pub fn begin(&self, conversation_id: &str) -> AppResult<CancellationToken> {
        let mut active = self.active.lock().map_err(AppError::internal)?;
        if active.contains_key(conversation_id) {
            return Err(AppError::Conflict(
                "Solis is already responding in this conversation.".into(),
            ));
        }
        let token = CancellationToken::new();
        active.insert(conversation_id.to_string(), token.clone());
        Ok(token)
    }

    pub fn cancel(&self, conversation_id: &str) -> bool {
        match self.active.lock() {
            Ok(active) => active
                .get(conversation_id)
                .map(|token| token.cancel())
                .is_some(),
            Err(_) => false,
        }
    }

    pub fn finish(&self, conversation_id: &str) {
        if let Ok(mut active) = self.active.lock() {
            active.remove(conversation_id);
        }
    }

    pub fn is_active(&self, conversation_id: &str) -> bool {
        self.active
            .lock()
            .map(|active| active.contains_key(conversation_id))
            .unwrap_or(false)
    }

    pub fn cancel_all(&self) -> usize {
        match self.active.lock() {
            Ok(active) => {
                active.values().for_each(CancellationToken::cancel);
                active.len()
            }
            Err(_) => 0,
        }
    }
}
