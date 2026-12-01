use serde::{Deserialize, Serialize};

use crate::workspace::models::conversation::ResponseStyle;
use crate::workspace::models::preferences::{
    AiPreferences, CodePreferences, NotificationPreferences,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextSize {
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SendShortcut {
    #[default]
    Enter,
    Modifier,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InterfacePreferences {
    pub text_size: TextSize,
    pub send_shortcut: SendShortcut,
    pub animated_background: bool,
    pub reduce_motion: bool,
    pub show_model_on_replies: bool,
    pub confirm_before_delete: bool,
}

impl Default for InterfacePreferences {
    fn default() -> Self {
        Self {
            text_size: TextSize::Medium,
            send_shortcut: SendShortcut::Enter,
            animated_background: true,
            reduce_motion: false,
            show_model_on_replies: true,
            confirm_before_delete: true,
        }
    }
}

impl InterfacePreferences {
    pub fn parse(raw: &str) -> Self {
        serde_json::from_str(raw).unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsDto {
    pub preferred_model: Option<String>,
    pub response_style: ResponseStyle,
    pub notifications_enabled: bool,
    pub close_to_tray: bool,
    pub interface: InterfacePreferences,
    pub ai: AiPreferences,
    pub notifications: NotificationPreferences,
    pub code: CodePreferences,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsUpdate {
    pub preferred_model: Option<String>,
    pub response_style: Option<ResponseStyle>,
    pub notifications_enabled: Option<bool>,
    pub close_to_tray: Option<bool>,
    pub interface: Option<InterfacePreferences>,
    pub ai: Option<AiPreferences>,
    pub notifications: Option<NotificationPreferences>,
    pub code: Option<CodePreferences>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiStatus {
    pub configured: bool,
    pub max_upload_bytes: u64,
}
