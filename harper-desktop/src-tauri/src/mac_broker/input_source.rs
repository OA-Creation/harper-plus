//! Text Input Sources must be queried on the macOS main thread.
use core_foundation::{
    array::{CFArray, CFArrayRef},
    base::{CFType, CFTypeRef, TCFType},
    boolean::CFBoolean,
    dictionary::{CFDictionary, CFDictionaryRef},
    string::{CFString, CFStringRef},
};
use objc2::MainThreadMarker;
use std::collections::HashSet;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyInputSourceCategory: CFStringRef;
    static kTISCategoryKeyboardInputSource: CFStringRef;
    static kTISPropertyInputSourceIsSelectCapable: CFStringRef;
    static kTISPropertyInputSourceID: CFStringRef;
    static kTISPropertyLocalizedName: CFStringRef;

    fn TISCreateInputSourceList(filter: CFDictionaryRef, include_all_installed: u8) -> CFArrayRef;
    fn TISCopyCurrentKeyboardInputSource() -> CFTypeRef;
    fn TISGetInputSourceProperty(source: CFTypeRef, key: CFStringRef) -> CFTypeRef;
}

#[derive(Debug, serde::Serialize)]
pub struct InputSource {
    pub id: String,
    pub name: String,
}

fn string_property(source: &CFType, key: CFStringRef) -> Option<String> {
    // TIS owns property values. Retain the string until we have copied it.
    let value = unsafe { TISGetInputSourceProperty(source.as_CFTypeRef(), key) };
    if value.is_null() {
        return None;
    }
    let value = unsafe { CFString::wrap_under_get_rule(value.cast()) }.to_string();
    (!value.is_empty()).then_some(value)
}

fn source_id(source: &CFType) -> Option<String> {
    string_property(source, unsafe { kTISPropertyInputSourceID })
}

#[allow(dead_code)]
pub fn enabled_sources(_: MainThreadMarker) -> Vec<InputSource> {
    // Exclude palettes and parent input methods whose individual modes are selectable.
    let filter = unsafe {
        CFDictionary::from_CFType_pairs(&[
            (
                CFString::wrap_under_get_rule(kTISPropertyInputSourceCategory),
                CFString::wrap_under_get_rule(kTISCategoryKeyboardInputSource).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kTISPropertyInputSourceIsSelectCapable),
                CFBoolean::true_value().as_CFType(),
            ),
        ])
    };
    let list = unsafe { TISCreateInputSourceList(filter.as_concrete_TypeRef(), 0) };
    if list.is_null() {
        return Vec::new();
    }
    // The Create rule gives us the array, which retains the input sources.
    let sources = unsafe { CFArray::<CFType>::wrap_under_create_rule(list) };
    let mut seen = HashSet::new();
    sources
        .iter()
        .filter_map(|source| {
            let id = source_id(&source)?;
            if !seen.insert(id.clone()) {
                return None;
            }
            let name = string_property(&source, unsafe { kTISPropertyLocalizedName })
                .unwrap_or_else(|| id.clone());
            Some(InputSource { id, name })
        })
        .collect()
}

pub fn current_id(_: MainThreadMarker) -> Option<String> {
    let source = unsafe { TISCopyCurrentKeyboardInputSource() };
    if source.is_null() {
        return None;
    }
    // Balance the Copy even when the ID is unavailable.
    let source = unsafe { CFType::wrap_under_create_rule(source) };
    source_id(&source)
}

pub fn allows_checking(selected: &[String], current: Option<&str>) -> bool {
    current.is_some_and(|id| !id.is_empty() && selected.iter().any(|item| item == id))
}

#[cfg(test)]
mod tests {
    use super::allows_checking;

    const ABC: &str = "com.apple.keylayout.ABC";
    const WECHAT: &str = "com.tencent.inputmethod.wetype";

    #[test]
    fn selection_uses_exact_ids_and_respects_removal() {
        let mut selected = vec![ABC.to_owned(), WECHAT.to_owned()];
        assert!(allows_checking(&selected, Some(WECHAT)));
        selected.pop();
        assert!(!allows_checking(&selected, Some(WECHAT)));
        assert!(allows_checking(&selected, Some(ABC)));
    }

    #[test]
    fn parent_input_method_and_selectable_modes_are_distinct() {
        let pinyin = "com.tencent.inputmethod.wetype.pinyin";
        let selected = [pinyin.to_owned()];
        assert!(allows_checking(&selected, Some(pinyin)));
        assert!(!allows_checking(&selected, Some(WECHAT)));
        assert!(!allows_checking(&[WECHAT.to_owned()], Some(pinyin)));
        assert!(!allows_checking(
            &selected,
            Some("com.tencent.inputmethod.wetype.wubi")
        ));
    }

    #[test]
    fn empty_selection_pauses_every_source() {
        assert!(!allows_checking(&[], Some(ABC)));
        assert!(!allows_checking(&[], Some(WECHAT)));
    }

    #[test]
    fn newly_enabled_layout_is_not_implicitly_selected() {
        let selected = [ABC.to_owned()];
        assert!(!allows_checking(&selected, Some("com.apple.keylayout.US")));
    }

    #[test]
    fn unavailable_or_invalid_id_pauses_checking() {
        let selected = [ABC.to_owned(), String::new()];
        assert!(!allows_checking(&selected, None));
        assert!(!allows_checking(&selected, Some("")));
    }
}
