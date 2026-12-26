//! A selected passage is a capability held by one live job. Never reconstruct
//! it from a log, an app name, or a matching substring in the current field.
use crate::{FieldState, Focus};
use anyhow::{Context, Result, ensure};

impl Focus {
    pub fn replacement_block(&self, current: &Self, source: &str) -> Option<&'static str> {
        if current.info.is_secure || current.app.is_elevated {
            return Some("protected");
        }
        if self.app.pid.is_none()
            || self.app.pid != current.app.pid
            || self.app.app_id != current.app.app_id
            || self.app.app_name != current.app.app_name
        {
            return Some("app_changed");
        }
        if self.info.role != current.info.role {
            return Some("role_changed");
        }
        if current.read_error.is_some() {
            return Some("read_failed");
        }
        self.state.replacement_block(&current.state, source)
    }

    pub(crate) fn check_replacement(&self, source: &str) -> Result<()> {
        let field = self.field.as_ref().context("missing_original_field")?;
        ensure!(field.is_focused()?, "field_changed");
        #[cfg(target_os = "macos")]
        self.verify_formatting()?;
        let current = field.read()?;
        if let Some(reason) = self.state.replacement_block(&current, source) {
            anyhow::bail!(reason);
        }
        ensure!(field.is_focused()?, "field_changed");
        Ok(())
    }
}

impl FieldState {
    fn replacement_block(&self, current: &Self, source: &str) -> Option<&'static str> {
        let Some((_, length)) = self.selection else {
            return Some("missing_range");
        };
        if current.selection != self.selection {
            return Some("range_changed");
        }
        if length == 0 || length != crate::utf16_len(source) {
            return Some("invalid_range");
        }
        // A clipboard read may prepare an edit. Only native evidence can
        // authorize writing it, including a formerly opaque browser range.
        let selected = current
            .selected_text
            .as_deref()
            .filter(|s| !s.trim().is_empty());
        let range = current.range_text();
        if selected.or(range) != Some(source) || range.is_some_and(|s| s != source) {
            return Some("content_changed_or_unreadable");
        }
        if self.text.is_some() && self.text != current.text {
            return Some("field_value_changed");
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_range_and_content_are_both_required() {
        let original = FieldState {
            text: Some("aaa".into()),
            selection: Some((0, 2)),
            selected_text: Some("aa".into()),
        };
        assert_eq!(original.replacement_block(&original, "aa"), None);
        let mut next = original.clone();
        next.selection = Some((1, 2));
        assert_eq!(
            original.replacement_block(&next, "aa"),
            Some("range_changed")
        );
        next.selection = original.selection;
        next.text = Some("abb".into());
        assert!(original.replacement_block(&next, "aa").is_some());
        next.text = None;
        next.selected_text = None;
        assert!(original.replacement_block(&next, "aa").is_some());
        let opaque = FieldState {
            selection: Some((0, 2)),
            ..Default::default()
        };
        assert!(opaque.replacement_block(&opaque, "aa").is_some());
        assert!(opaque.replacement_block(&original, "aa").is_none());
    }
}
