//! Read the file type's localized metadata in the isolated Properties helper.
use super::super::super::properties::page_content::Row;
use std::path::Path;
use windows::{
    Win32::{
        Storage::FileSystem::*,
        System::Com::{CoTaskMemFree, StructuredStorage::PropVariantClear},
        UI::Shell::PropertiesSystem::*,
    },
    core::{Interface, PCWSTR, PWSTR},
};

unsafe fn take(text: PWSTR) -> String {
    let value = unsafe { text.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(text.0.cast())) };
    value
}
pub(super) fn read(path: &Path) -> windows::core::Result<Vec<Row>> {
    let path = arke_core::wide(path);
    unsafe {
        let path = PCWSTR(path.as_ptr());
        let attrs = GetFileAttributesW(path);
        let flags = if attrs
            & (FILE_ATTRIBUTE_OFFLINE.0
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0
                | FILE_ATTRIBUTE_RECALL_ON_OPEN.0)
            != 0
        {
            GPS_FASTPROPERTIESONLY
        } else {
            GPS_BESTEFFORT
        };
        let store: IPropertyStore = SHGetPropertyStoreFromParsingName(path, None, flags)?;
        let mut rows = vec![];
        for i in 0..store.GetCount()? {
            let mut key = Default::default();
            if store.GetAt(i, &mut key).is_err() {
                continue;
            }
            let mut ptr = std::ptr::null_mut();
            if PSGetPropertyDescription(&key, &IPropertyDescription::IID, &mut ptr).is_err() {
                continue;
            }
            let description = IPropertyDescription::from_raw(ptr);
            let Ok(label) = description.GetDisplayName().map(|p| take(p)) else {
                continue;
            };
            if label.is_empty() {
                continue;
            }
            let Ok(mut value) = store.GetValue(&key) else {
                continue;
            };
            let text = description
                .FormatForDisplay(&value, PDFF_DEFAULT)
                .map(|p| take(p));
            let _ = PropVariantClear(&mut value);
            if let Ok(text) = text
                && !text.is_empty()
            {
                rows.push(Row::Field(label, text));
            }
        }
        if rows.is_empty() {
            rows.push(Row::Text(rust_i18n::t!("props.no_entries").into_owned()));
        }
        Ok(rows)
    }
}
