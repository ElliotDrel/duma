//! The `OpenAI` API key lives in the OS credential store (Windows Credential Manager, macOS Keychain),
//! never in settings or logs. `OPENAI_API_KEY` overrides it for development; debug builds also read it
//! from the gitignored `.env` at the repo root (found by searching up from the working directory).

use anyhow::Result;

#[cfg(debug_assertions)]
fn load_dotenv() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = dotenvy::dotenv();
    });
}

const SERVICE: &str = "Duma";
const ACCOUNT: &str = "openai-api-key";

fn entry() -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(SERVICE, ACCOUNT)?)
}

pub fn api_key() -> Option<String> {
    #[cfg(debug_assertions)]
    load_dotenv();
    if let Ok(key) = std::env::var("OPENAI_API_KEY")
        && !key.trim().is_empty()
    {
        return Some(key.trim().to_string());
    }
    entry()
        .ok()?
        .get_password()
        .ok()
        .filter(|k| !k.trim().is_empty())
}

pub fn set_api_key(key: &str) -> Result<()> {
    let key = key.trim();
    if key.is_empty() {
        let _ = entry()?.delete_credential();
        return Ok(());
    }
    Ok(entry()?.set_password(key)?)
}

/// For display: `sk-…abcd`.
pub fn masked(key: &str) -> String {
    // Real keys are far longer. Anything short would be mostly revealed by head and tail.
    if key.chars().count() < 20 {
        return "••••".into();
    }
    let tail: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let head: String = key.chars().take(3).collect();
    format!("{head}…{tail}")
}

#[cfg(test)]
mod tests {
    use super::masked;

    #[test]
    fn masked_shows_only_the_ends_of_a_long_key() {
        assert_eq!(masked("sk-0123456789abcdefg"), "sk-…defg");
    }

    #[test]
    fn masked_hides_a_short_key_entirely() {
        assert_eq!(masked("sk-0123456789abcdef"), "••••");
    }
}
