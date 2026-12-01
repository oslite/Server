use crate::error::ApiResult as AppResult;
use crate::state::ServerState as AppState;
use crate::workspace::models::artifact::ArtifactDto;
use crate::workspace::repositories::conversations;

const MESSAGE_SCAN_LIMIT: i64 = 300;
const MIN_ARTIFACT_LINES: usize = 2;

#[derive(Debug, PartialEq, Eq)]
pub struct CodeBlock {
    pub language: String,
    pub code: String,
}

pub async fn list(state: &AppState, user_id: &str) -> AppResult<Vec<ArtifactDto>> {
    let sources = conversations::artifact_sources(&state.db, user_id, MESSAGE_SCAN_LIMIT).await?;
    let mut artifacts = Vec::new();
    for source in sources {
        for (index, block) in extract_code_blocks(&source.content).into_iter().enumerate() {
            let line_count = block.code.lines().count();
            if line_count < MIN_ARTIFACT_LINES {
                continue;
            }
            artifacts.push(ArtifactDto {
                id: format!("{}:{index}", source.message_id),
                language: block.language,
                code: block.code,
                line_count,
                message_id: source.message_id.clone(),
                conversation_id: source.conversation_id.clone(),
                conversation_title: source.conversation_title.clone(),
                created_at: source.created_at,
            });
        }
    }
    Ok(artifacts)
}

pub fn extract_code_blocks(markdown: &str) -> Vec<CodeBlock> {
    let mut blocks = Vec::new();
    let mut current: Option<(String, usize, Vec<&str>)> = None;

    for line in markdown.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let fence_len = trimmed.chars().take_while(|c| *c == '`').count();
        let is_fence = indent <= 3 && fence_len >= 3;
        let open_len = current.as_ref().map(|(_, open_len, _)| *open_len);

        match open_len {
            Some(open_len)
                if is_fence && fence_len >= open_len && trimmed[fence_len..].trim().is_empty() =>
            {
                if let Some((language, _, lines)) = current.take() {
                    blocks.push(CodeBlock {
                        language: if language.is_empty() {
                            "text".into()
                        } else {
                            language
                        },
                        code: lines.join("\n"),
                    });
                }
            }
            Some(_) => {
                if let Some((_, _, lines)) = current.as_mut() {
                    lines.push(line);
                }
            }
            None if is_fence => {
                let language = trimmed[fence_len..]
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_lowercase();
                current = Some((language, fence_len, Vec::new()));
            }
            None => {}
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_fenced_blocks_with_languages() {
        let markdown =
            "Intro\n```rust\nfn main() {}\nlet x = 1;\n```\ntext\n````\nraw ``` inside\n````";
        let blocks = extract_code_blocks(markdown);
        assert_eq!(blocks.len(), 2);
        assert_eq!(
            blocks[0],
            CodeBlock {
                language: "rust".into(),
                code: "fn main() {}\nlet x = 1;".into()
            }
        );
        assert_eq!(blocks[1].language, "text");
        assert_eq!(blocks[1].code, "raw ``` inside");
    }

    #[test]
    fn ignores_unterminated_blocks() {
        assert!(extract_code_blocks("```js\nconsole.log(1)").is_empty());
    }
}
