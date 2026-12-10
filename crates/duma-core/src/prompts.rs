//! Request builders. Static instructions go first (and stay byte-identical) so prompt caching applies;
//! variable content goes in the input, delimited as data.

use crate::settings::Settings;

/// Spell check's fixed instructions (byte-identical to the old built-in "Spell check" preset).
pub const SPELL_CHECK_PROMPT: &str = "Fix the grammar and spelling of the text. Preserve all formatting, line breaks, and special characters. \
     Do not add or remove any content.\nReturn only the resulting text, with no quotes or commentary.";

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct PromptContext {
    pub app_name: Option<String>,
    pub window_title: Option<String>,
    /// Bounded text before the cursor or selection.
    pub before_cursor: Option<String>,
    pub vocabulary: Vec<String>,
}

fn context_block(context: &PromptContext) -> String {
    let mut lines = Vec::new();
    if let Some(app) = &context.app_name {
        lines.push(format!("app: {app}"));
    }
    if let Some(window) = context.window_title.as_deref().filter(|w| !w.is_empty()) {
        lines.push(format!("window: {window}"));
    }
    if !context.vocabulary.is_empty() {
        lines.push(format!(
            "preferred spellings: {}",
            context.vocabulary.join(", ")
        ));
    }
    if let Some(before) = context
        .before_cursor
        .as_deref()
        .filter(|b| !b.trim().is_empty())
    {
        lines.push(format!("text before the cursor:\n{before}"));
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("<context>\n{}\n</context>\n", lines.join("\n"))
    }
}

pub fn dictation(
    settings: &Settings,
    transcript: &str,
    context: &PromptContext,
) -> (String, String) {
    let input = format!(
        "{}<transcript>\n{}\n</transcript>",
        context_block(context),
        transcript.trim()
    );
    (settings.dictation_prompt.clone(), input)
}

pub fn spell_check(text: &str) -> (String, String) {
    (
        SPELL_CHECK_PROMPT.to_string(),
        format!("<text>\n{text}\n</text>"),
    )
}

/// Stable 64-bit FNV-1a hash of a prompt, logged with every model call to group results by prompt version.
pub fn hash(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictation_wraps_transcript_as_data() {
        let context = PromptContext {
            app_name: Some("Slack".into()),
            ..Default::default()
        };
        let (_, input) = dictation(&Settings::default(), " hello ", &context);
        assert_eq!(
            input,
            "<context>\napp: Slack\n</context>\n<transcript>\nhello\n</transcript>"
        );
    }

    #[test]
    fn hash_is_stable() {
        assert_eq!(hash("abc"), "e71fa2190541574b");
    }
}
