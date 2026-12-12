//! The Supabase URL and publishable key are public.
pub(crate) const URL: &str = "https://lppvkjxiuixbljckwyfg.supabase.co";
pub(crate) const KEY: &str = "sb_publishable_U1IoSPFUJN49aF7BZi-aXw_xnhDI44g";

/// Characters of field text kept in the local log on each side of the cursor.
pub const LOG_CONTEXT_CHARS: usize = 2000;

/// Characters of field text sent to the model before the cursor (0 sends none).
pub const MODEL_CONTEXT_CHARS: usize = 600;

/// The polish function's limits on the app name and window title it accepts.
pub(crate) const APP_NAME_CHARS: usize = 200;
pub(crate) const WINDOW_TITLE_CHARS: usize = 300;
