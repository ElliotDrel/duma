//! Keep only the original selection's RTF in memory. Never request the document,
//! use the clipboard for style discovery, or archive attributed data in logs.
use super::{CFRangeRaw, Element, FieldHandle};
use crate::Focus;
use accessibility_sys::{
    AXUIElementCopyParameterizedAttributeValue, AXValueCreate, kAXErrorSuccess,
    kAXRTFForRangeParameterizedAttribute, kAXValueTypeCFRange,
};
use anyhow::{Context, Result, ensure};
use core_foundation::base::{CFGetTypeID, CFRelease, TCFType};
use core_foundation::data::CFData;
use core_foundation::string::CFString;
use objc2::{
    AnyThread,
    rc::{Retained, autoreleasepool},
};
use objc2_app_kit::NSAttributedStringAppKitDocumentFormats;
use objc2_foundation::{
    NSAttributedString, NSData, NSDictionary, NSMutableAttributedString, NSRange, NSString,
};

const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Formatting {
    original: Option<Vec<u8>>,
    pub(crate) result: Option<Vec<u8>>,
    plain: bool,
}

impl std::fmt::Debug for Formatting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Formatting").finish_non_exhaustive()
    }
}

impl Element {
    fn selected_rtf(&self, selection: (usize, usize)) -> Option<Vec<u8>> {
        let range = CFRangeRaw {
            location: selection.0.try_into().ok()?,
            length: selection.1.try_into().ok()?,
        };
        let name = CFString::new(kAXRTFForRangeParameterizedAttribute);
        // SAFETY: The source is a live CFRange with the native layout.
        let param =
            unsafe { AXValueCreate(kAXValueTypeCFRange, std::ptr::from_ref(&range).cast()) };
        if param.is_null() {
            return None;
        }
        let mut output = std::ptr::null();
        // SAFETY: The AX worker owns the element and parameter and output is writable.
        let status = unsafe {
            AXUIElementCopyParameterizedAttributeValue(
                self.0,
                name.as_concrete_TypeRef(),
                param.cast(),
                &raw mut output,
            )
        };
        // SAFETY: Release our created parameter after the synchronous call.
        unsafe { CFRelease(param.cast()) };
        if status != kAXErrorSuccess || output.is_null() {
            return None;
        }
        // SAFETY: Copy returned a live owned CF value.
        if unsafe { CFGetTypeID(output) } != CFData::type_id() {
            // SAFETY: Drop the unexpected owned value.
            unsafe { CFRelease(output) };
            return None;
        }
        // SAFETY: The return type was verified and ownership transfers to CFData.
        let data = unsafe { CFData::wrap_under_create_rule(output.cast()) };
        (data.bytes().len() <= MAX_BYTES).then(|| data.bytes().to_vec())
    }
}

impl FieldHandle {
    fn rtf(&self, range: (usize, usize)) -> Result<Option<Vec<u8>>> {
        self.with_element(move |e| {
            ensure!(
                e.is_focused()? && !super::secure_input_active(),
                "field_changed"
            );
            // Recheck before reading the selected range; never sample stale
            // offsets in a different or newly protected field.
            ensure!(e.read()?.selection == Some(range), "selection_changed");
            Ok(e.selected_rtf(range))
        })
    }
}

fn decode(bytes: &[u8]) -> Option<Retained<NSAttributedString>> {
    // SAFETY: The optional document attributes out-parameter is omitted.
    unsafe {
        NSAttributedString::initWithRTF_documentAttributes(
            NSAttributedString::alloc(),
            &NSData::with_bytes(bytes),
            None,
        )
    }
}

fn project(bytes: &[u8], source: &str, output: &str) -> Option<Vec<u8>> {
    let changes = crate::formatting::edits(source, output)?;
    let original = decode(bytes)?;
    if original.string().to_string() != source {
        return None;
    }
    let result = NSMutableAttributedString::initWithAttributedString(
        NSMutableAttributedString::alloc(),
        &original,
    );
    for change in changes.into_iter().rev() {
        // Replacements inherit the first replaced character's attributes.
        // For insertion require the adjacent runs to agree.
        let first = if change.start == change.end {
            change.start.saturating_sub(1)
        } else {
            change.start
        };
        let limit = if change.start == change.end {
            (change.end + 1).min(original.length())
        } else {
            change.end
        };
        let mut run = NSRange::new(0, 0);
        if first >= original.length() {
            return None;
        }
        // SAFETY: first is inside original, and run is a writable NSRange.
        let attributes = unsafe { original.attributesAtIndex_effectiveRange(first, &raw mut run) };
        if run.location.checked_add(run.length)? < limit
            || attributes
                .objectForKey(&NSString::from_str("NSLink"))
                .is_some()
        {
            return None;
        }
        result.replaceCharactersInRange_withString(
            NSRange::new(change.start, change.end - change.start),
            &NSString::from_str(&change.text),
        );
    }
    if result.string().to_string() != output {
        return None;
    }
    // SAFETY: The range covers the complete result and the typed dictionary is empty.
    let rtf = unsafe {
        result
            .RTFFromRange_documentAttributes(NSRange::new(0, result.length()), &NSDictionary::new())
    }?;
    if rtf.len() > MAX_BYTES {
        return None;
    }
    let bytes = rtf.to_vec();
    let decoded = decode(&bytes)?;
    #[cfg(test)]
    if !decoded.isEqualToAttributedString(&result) {
        eprintln!("Synthetic RTF changed during export: {result:?} -> {decoded:?}");
    }
    decoded.isEqualToAttributedString(&result).then_some(bytes)
}

impl Focus {
    pub fn capture_formatting(&mut self) {
        if let (Some(field), Some(range)) = (&self.field, self.state.selection)
            && (1..=40_000).contains(&range.1)
        {
            self.formatting.original = field.rtf(range).ok().flatten();
        }
    }

    pub fn prepare_formatting(&mut self, source: &str, output: &str) -> bool {
        self.formatting.result = self
            .formatting
            .original
            .as_ref()
            .and_then(|rtf| autoreleasepool(|_| project(rtf, source, output)));
        self.formatting.result.is_some()
    }

    pub fn allow_plain_replacement(&mut self) {
        self.formatting.plain = true;
    }

    pub(crate) fn verify_formatting(&self) -> Result<()> {
        ensure!(
            self.formatting.result.is_some() || self.formatting.plain,
            "formatting_unconfirmed"
        );
        if let Some(original) = &self.formatting.original {
            let field = self.field.as_ref().context("missing_field")?;
            let current = field.rtf(self.state.selection.context("missing_range")?)?;
            ensure!(current.as_ref() == Some(original), "formatting_changed");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_bold_and_italic_round_trip_in_one_payload() {
        autoreleasepool(|_| {
            let original = br"{\rtf1\ansi{\fonttbl{\f0 Helvetica;}}\f0\fs24\b teh\b0  \i wrld\i0}";
            let expected = br"{\rtf1\ansi{\fonttbl{\f0 Helvetica;}}\f0\fs24\b the\b0  \i world\i0}";
            let input = decode(original).expect("decode synthetic RTF");
            assert_eq!(input.string().to_string(), "teh wrld");
            let changes = crate::formatting::edits("teh wrld", "the world").unwrap();
            assert_eq!(changes.len(), 2);
            let mapped = project(original, "teh wrld", "the world")
                .unwrap_or_else(|| panic!("cannot project {changes:?} onto {input:?}"));
            assert!(
                decode(&mapped)
                    .unwrap()
                    .isEqualToAttributedString(&decode(expected).unwrap())
            );
            assert!(project(original, "other", "the world").is_none());
        });
    }
}
