use crate::workspace::models::conversation::MessageRole;

#[derive(Clone, Debug)]
pub struct ChatTurn {
    pub role: MessageRole,
    pub content: String,
}

pub fn normalize_turns(turns: Vec<ChatTurn>) -> Vec<ChatTurn> {
    let mut normalized: Vec<ChatTurn> = Vec::with_capacity(turns.len());
    for turn in turns
        .into_iter()
        .filter(|turn| !turn.content.trim().is_empty())
    {
        match normalized.last_mut() {
            Some(previous) if previous.role == turn.role => {
                previous.content.push_str("\n\n");
                previous.content.push_str(&turn.content);
            }
            _ => normalized.push(turn),
        }
    }
    while normalized
        .first()
        .is_some_and(|turn| turn.role == MessageRole::Assistant)
    {
        normalized.remove(0);
    }
    normalized
}

pub fn fit_to_budget(turns: Vec<ChatTurn>, char_budget: usize) -> Vec<ChatTurn> {
    let mut used = 0usize;
    let mut kept: Vec<ChatTurn> = Vec::new();
    for turn in turns.into_iter().rev() {
        let size = turn.content.chars().count();
        if !kept.is_empty() && used + size > char_budget {
            break;
        }
        used += size;
        kept.push(turn);
    }
    kept.reverse();
    normalize_turns(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(role: MessageRole, content: &str) -> ChatTurn {
        ChatTurn {
            role,
            content: content.to_string(),
        }
    }

    #[test]
    fn merges_consecutive_roles_and_drops_leading_assistant_turns() {
        let turns = vec![
            turn(MessageRole::Assistant, "orphan"),
            turn(MessageRole::User, "a"),
            turn(MessageRole::User, "b"),
            turn(MessageRole::Assistant, ""),
            turn(MessageRole::Assistant, "c"),
        ];
        let normalized = normalize_turns(turns);
        assert_eq!(normalized.len(), 2);
        assert_eq!(normalized[0].content, "a\n\nb");
        assert_eq!(normalized[1].content, "c");
    }

    #[test]
    fn keeps_most_recent_turns_within_budget() {
        let turns = vec![
            turn(MessageRole::User, "aaaaaaaaaa"),
            turn(MessageRole::Assistant, "bbbbbbbbbb"),
            turn(MessageRole::User, "cccc"),
        ];
        let fitted = fit_to_budget(turns, 15);
        assert_eq!(fitted.len(), 1);
        assert_eq!(fitted[0].content, "cccc");
    }
}
