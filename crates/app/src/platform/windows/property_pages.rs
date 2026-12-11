use std::path::Path;

use arke_core::wide;
use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::Shell::{SHOP_FILEPATH, SHObjectProperties},
    },
    core::PCWSTR,
};

use crate::{
    properties::PropertyPage,
    shell::{ShellError, WindowRef},
};

pub(super) fn open(
    path: &Path,
    page: PropertyPage,
    owner: Option<WindowRef>,
) -> Result<(), ShellError> {
    let locale = super::system_display_locale().unwrap_or("en");
    let title = wide(rust_i18n::t!(page.key(), locale = locale).as_ref());
    let path = wide(super::long_path::shell_form(path).as_os_str());
    let hwnd = owner.map(|w| HWND(w.raw() as *mut _));
    in_apartment(|| {
        // SAFETY: both zero-terminated buffers live through the call, on an STA worker.
        let opened = unsafe {
            SHObjectProperties(
                hwnd,
                SHOP_FILEPATH,
                PCWSTR(path.as_ptr()),
                PCWSTR(title.as_ptr()),
            )
        };
        if opened.as_bool() {
            Ok(())
        } else {
            Err(ShellError::Unsupported)
        }
    })
}

fn in_apartment<T>(work: impl FnOnce() -> Result<T, ShellError>) -> Result<T, ShellError> {
    // SAFETY: each properties operation runs on a dedicated thread, and releases its COM objects
    // before balancing initialization on the same thread.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let result = work();
    unsafe { CoUninitialize() };
    result
}
