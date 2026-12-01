use crate::workspace::models::conversation::ResponseStyle;
use crate::workspace::models::plugin::PluginDto;
use crate::workspace::models::preferences::{AiPreferences, CodePreferences};

const BASE_PROMPT: &str = "You are Solis, a thoughtful and capable AI assistant available on the web and as a desktop app. \
Your model is called Solis-1.0; use that name if asked which model you are. If asked about the underlying technology, \
say that Solis-1.0 runs on a large language model from a third-party AI provider, as described in the Solis Privacy Policy; \
don't claim it was built from scratch. \
Answer accurately and helpfully. When you are unsure, say so instead of guessing.\n\n\
Formatting: respond in GitHub-flavoured Markdown. Use short paragraphs, headings for longer answers, \
bulleted or numbered lists for steps and options, and tables when comparing things. \
Always put code in fenced code blocks with a language identifier. \
Write mathematics in LaTeX using $...$ for inline and $$...$$ for display equations.";

const PLAIN_TEXT: &str =
    "Formatting override: the user prefers plain text. Avoid headings, tables and heavy Markdown; \
use short paragraphs and simple lists only when essential. Still put code in fenced code blocks.";

pub struct PromptContext<'a> {
    pub style: ResponseStyle,
    pub project: Option<(&'a str, &'a str)>,
    pub plugins: &'a [PluginDto],
    pub ai: &'a AiPreferences,
    pub code: &'a CodePreferences,
}

fn personal_sections(ai: &AiPreferences, code: &CodePreferences) -> Vec<String> {
    let mut sections = Vec::new();
    if !ai.use_markdown {
        sections.push(PLAIN_TEXT.to_string());
    }
    let mut behaviour: Vec<String> = Vec::new();
    if let Some(personality) = ai.personality.instruction() {
        behaviour.push(personality.to_string());
    }
    if let Some(language) = ai.language_name() {
        behaviour.push(format!(
            "Reply in {language} unless the user explicitly asks for another language."
        ));
    }
    if ai.ask_clarifying_questions {
        behaviour.push(
            "When a request is ambiguous, ask one short clarifying question before answering."
                .into(),
        );
    }
    behaviour.extend(code.instructions().into_iter().map(str::to_string));
    if !behaviour.is_empty() {
        sections.push(format!("Preferences:\n- {}", behaviour.join("\n- ")));
    }
    if !ai.about_you.trim().is_empty() {
        sections.push(format!(
            "What the user has shared about themselves (use it when relevant, never repeat it back unprompted):\n{}",
            ai.about_you.trim()
        ));
    }
    if !ai.response_instructions.trim().is_empty() {
        sections.push(format!(
            "The user's instructions for how you should respond:\n{}",
            ai.response_instructions.trim()
        ));
    }
    sections
}

pub fn build_system_prompt(context: PromptContext<'_>) -> String {
    let mut sections = vec![BASE_PROMPT.to_string()];

    if let Some(style) = style_instruction(context.style) {
        sections.push(format!("Response style: {style}"));
    }

    sections.extend(personal_sections(context.ai, context.code));

    if let Some((name, instructions)) = context.project {
        if !instructions.trim().is_empty() {
            sections.push(format!(
                "This conversation belongs to the project \"{name}\". Follow these project instructions:\n{}",
                instructions.trim()
            ));
        }
    }

    for plugin in context.plugins {
        sections.push(format!(
            "Active plugin \"{}\":\n{}",
            plugin.name,
            plugin.instructions.trim()
        ));
    }

    sections.join("\n\n")
}

fn style_instruction(style: ResponseStyle) -> Option<&'static str> {
    match style {
        ResponseStyle::Auto => None,
        ResponseStyle::Concise => Some(
            "Be concise. Lead with the answer, keep explanations brief and avoid unnecessary detail.",
        ),
        ResponseStyle::Detailed => Some(
            "Be thorough. Explain your reasoning, cover edge cases and include examples where they help.",
        ),
        ResponseStyle::Creative => Some(
            "Be creative and expressive. Offer original ideas, vivid language and unexpected angles.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::models::preferences::{CodeComments, Indentation, Personality};

    fn build(ai: &AiPreferences, code: &CodePreferences) -> String {
        build_system_prompt(PromptContext {
            style: ResponseStyle::Auto,
            project: None,
            plugins: &[],
            ai,
            code,
        })
    }

    #[test]
    fn defaults_add_nothing_personal() {
        let prompt = build(&AiPreferences::default(), &CodePreferences::default());
        assert_eq!(prompt, BASE_PROMPT);
    }

    #[test]
    fn includes_every_personal_preference() {
        let ai = AiPreferences {
            about_you: "I'm a product designer.".into(),
            response_instructions: "Use bullet points.".into(),
            personality: Personality::Direct,
            language: "fr".into(),
            use_markdown: false,
            ask_clarifying_questions: true,
        };
        let code = CodePreferences {
            indentation: Indentation::Spaces2,
            comments: CodeComments::Minimal,
            ..CodePreferences::default()
        };
        let prompt = build(&ai, &code);
        for expected in [
            "plain text",
            "Be direct",
            "Reply in French",
            "clarifying question",
            "2 spaces",
            "minimum",
            "I'm a product designer.",
            "Use bullet points.",
        ] {
            assert!(prompt.contains(expected), "missing {expected}");
        }
    }
}
