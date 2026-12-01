use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub const MAX_INSTRUCTION_CHARS: usize = 1500;

pub const LANGUAGES: &[(&str, &str)] = &[
    ("auto", "the same language the user writes in"),
    ("en-GB", "British English"),
    ("en-US", "American English"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("nl", "Dutch"),
    ("pl", "Polish"),
    ("tr", "Turkish"),
    ("ar", "Arabic"),
    ("hi", "Hindi"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("zh", "Simplified Chinese"),
];

pub fn parse_json<T: DeserializeOwned + Default>(raw: &str) -> T {
    serde_json::from_str(raw).unwrap_or_default()
}

pub fn to_json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string())
}

fn clip(text: &str) -> String {
    text.trim().chars().take(MAX_INSTRUCTION_CHARS).collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Personality {
    #[default]
    Balanced,
    Warm,
    Direct,
    Professional,
    Playful,
}

impl Personality {
    pub fn instruction(self) -> Option<&'static str> {
        match self {
            Personality::Balanced => None,
            Personality::Warm => Some(
                "Be warm and encouraging. Acknowledge how the user feels when it matters, without becoming sentimental.",
            ),
            Personality::Direct => Some(
                "Be direct. Skip pleasantries, state conclusions plainly and point out problems without softening them.",
            ),
            Personality::Professional => Some(
                "Keep a professional, neutral tone suitable for work documents and colleagues.",
            ),
            Personality::Playful => Some(
                "Be light-hearted and witty where it fits, but never at the expense of accuracy.",
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiPreferences {
    pub about_you: String,
    pub response_instructions: String,
    pub personality: Personality,
    pub language: String,
    pub use_markdown: bool,
    pub ask_clarifying_questions: bool,
}

impl Default for AiPreferences {
    fn default() -> Self {
        Self {
            about_you: String::new(),
            response_instructions: String::new(),
            personality: Personality::Balanced,
            language: "auto".into(),
            use_markdown: true,
            ask_clarifying_questions: false,
        }
    }
}

impl AiPreferences {
    pub fn sanitized(mut self) -> Self {
        self.about_you = clip(&self.about_you);
        self.response_instructions = clip(&self.response_instructions);
        if !LANGUAGES.iter().any(|(code, _)| *code == self.language) {
            self.language = "auto".into();
        }
        self
    }

    pub fn language_name(&self) -> Option<&'static str> {
        LANGUAGES
            .iter()
            .find(|(code, _)| *code == self.language && *code != "auto")
            .map(|(_, name)| *name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NotificationPreferences {
    pub reply_finished: bool,
    pub only_when_background: bool,
    pub only_long_replies: bool,
    pub payment_confirmed: bool,
    pub usage_warnings: bool,
    pub usage_warning_percent: u8,
    pub sound: bool,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            reply_finished: true,
            only_when_background: true,
            only_long_replies: false,
            payment_confirmed: true,
            usage_warnings: true,
            usage_warning_percent: 80,
            sound: false,
        }
    }
}

impl NotificationPreferences {
    pub fn sanitized(mut self) -> Self {
        self.usage_warning_percent = match self.usage_warning_percent {
            percent if percent >= 90 => 90,
            percent if percent <= 50 => 50,
            _ => 80,
        };
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodeTheme {
    #[default]
    Solis,
    Mono,
    Contrast,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Indentation {
    #[default]
    Auto,
    Spaces2,
    Spaces4,
    Tabs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodeComments {
    #[default]
    Auto,
    Minimal,
    Thorough,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CodePreferences {
    pub syntax_highlighting: bool,
    pub theme: CodeTheme,
    pub font_size: u8,
    pub wrap_lines: bool,
    pub line_numbers: bool,
    pub tab_size: u8,
    pub collapse_long_blocks: bool,
    pub indentation: Indentation,
    pub comments: CodeComments,
}

impl Default for CodePreferences {
    fn default() -> Self {
        Self {
            syntax_highlighting: true,
            theme: CodeTheme::Solis,
            font_size: 13,
            wrap_lines: false,
            line_numbers: false,
            tab_size: 4,
            collapse_long_blocks: true,
            indentation: Indentation::Auto,
            comments: CodeComments::Auto,
        }
    }
}

impl CodePreferences {
    pub fn sanitized(mut self) -> Self {
        self.font_size = self.font_size.clamp(12, 15);
        self.tab_size = match self.tab_size {
            2 | 4 | 8 => self.tab_size,
            _ => 4,
        };
        self
    }

    pub fn instructions(&self) -> Vec<&'static str> {
        let mut lines = Vec::new();
        match self.indentation {
            Indentation::Auto => {}
            Indentation::Spaces2 => {
                lines.push("Indent code with 2 spaces unless the language requires otherwise.")
            }
            Indentation::Spaces4 => {
                lines.push("Indent code with 4 spaces unless the language requires otherwise.")
            }
            Indentation::Tabs => {
                lines.push("Indent code with tabs unless the language requires otherwise.")
            }
        }
        match self.comments {
            CodeComments::Auto => {}
            CodeComments::Minimal => lines.push(
                "Keep code comments to a minimum; prefer clear names and explain in prose instead.",
            ),
            CodeComments::Thorough => lines
                .push("Comment code thoroughly, explaining the purpose of each non-obvious step."),
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_missing_fields_with_defaults() {
        let ai: AiPreferences = parse_json(r#"{"aboutYou":"I'm a designer"}"#);
        assert_eq!(ai.about_you, "I'm a designer");
        assert!(ai.use_markdown);
        assert_eq!(ai.language, "auto");
        let code: CodePreferences = parse_json("not json");
        assert_eq!(code, CodePreferences::default());
    }

    #[test]
    fn sanitizes_out_of_range_values() {
        let ai = AiPreferences {
            about_you: "x".repeat(5000),
            language: "klingon".into(),
            ..AiPreferences::default()
        }
        .sanitized();
        assert_eq!(ai.about_you.chars().count(), MAX_INSTRUCTION_CHARS);
        assert_eq!(ai.language, "auto");
        let code = CodePreferences {
            font_size: 40,
            tab_size: 3,
            ..CodePreferences::default()
        }
        .sanitized();
        assert_eq!((code.font_size, code.tab_size), (15, 4));
        let notifications = NotificationPreferences {
            usage_warning_percent: 99,
            ..NotificationPreferences::default()
        }
        .sanitized();
        assert_eq!(notifications.usage_warning_percent, 90);
    }
}
