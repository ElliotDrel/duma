//! Fixed configuration: the models Duma calls and how much field text it uses. These are constants, not
//! user settings; the only user settings are in [`crate::settings`].

/// One Responses API model and how Duma calls it.
#[derive(Clone, Copy, Debug)]
pub struct ModelConfig {
    pub model: &'static str,
    pub reasoning_effort: Option<&'static str>,
    pub timeout_ms: u64,
}

/// Cleans up dictated speech.
pub const POLISH: ModelConfig = ModelConfig {
    model: "gpt-6-luna",
    reasoning_effort: Some("none"),
    timeout_ms: 6000,
};

/// Corrects the selection for spell check.
pub const SPELL_CHECK: ModelConfig = ModelConfig {
    model: "gpt-6.1-terra",
    reasoning_effort: Some("none"),
    timeout_ms: 15000,
};

/// Used with the recorded audio when streaming transcription fails.
pub const FALLBACK_TRANSCRIPTION_MODEL: &str = "gpt-transcribe";

/// Let OpenAI keep responses server-side (off: Duma's local log already has everything).
pub const OPENAI_STORE: bool = false;

/// Characters of field text kept in the local log on each side of the cursor.
pub const LOG_CONTEXT_CHARS: usize = 2000;

/// Characters of field text sent to the model before the cursor (0 sends none).
pub const MODEL_CONTEXT_CHARS: usize = 600;
