//! Open the Windows default-app picker for a file extension. This call waits for the
//! choice, so Properties can re-read the association on return.
use crate::shell::{DefaultAppDialog, ShellError, WindowRef};
use std::{ffi::OsString, path::Path};
use windows::{
    Win32::{
        Foundation::{E_INVALIDARG, ERROR_CANCELLED, ERROR_NOT_SUPPORTED, HWND},
        System::{
            Com::{
                CLSCTX_LOCAL_SERVER, CLSIDFromString, CoAllowSetForegroundWindow, CoCreateInstance,
            },
            Registry::HKEY_LOCAL_MACHINE,
        },
    },
    core::{AgileReference, HRESULT, IUnknown, IUnknown_Vtbl, PCWSTR},
};

#[windows_core::interface("6a283fe2-ecfa-4599-91c4-e80957137b26")]
unsafe trait IOpenWithLauncher: IUnknown {
    fn launch(&self, parent: HWND, extension: PCWSTR, flags: u32) -> HRESULT;
}

/// Run on an interactive Windows desktop with a test harness that dismisses the picker.
/// A unique extension keeps this probe independent of the user's real associations.
#[cfg(test)]
#[test]
#[ignore = "opens a native dialog when ARKE_PROBE_DEFAULT_PICKER is set"]
fn native_default_picker() {
    use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
    let Ok(owner) = std::env::var("ARKE_PROBE_DEFAULT_PICKER") else {
        return;
    };
    let name = format!("probe.arke-chooser-{}", std::process::id());
    let owner = super::WindowRef::from_raw(owner.parse().unwrap());
    unsafe { OleInitialize(None).unwrap() };
    let run = prepare(Path::new(&name), Some(owner)).unwrap();
    std::thread::spawn(run).join().unwrap().unwrap();
    unsafe { OleUninitialize() };
}

pub(super) fn prepare(
    path: &Path,
    owner: Option<WindowRef>,
) -> Result<DefaultAppDialog, ShellError> {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    let owner = owner.ok_or(ShellError::Unsupported)?;
    let extension = path
        .extension()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| windows::core::Error::from_hresult(E_INVALIDARG))?;
    let mut association = OsString::from(".");
    association.push(extension);
    let extension = arke_core::wide(association);
    let class = super::read_reg_string(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\OpenWith",
        "OpenWithLauncher",
    )
    .ok_or_else(|| windows::core::Error::from_hresult(ERROR_NOT_SUPPORTED.to_hresult()))?;
    let class = arke_core::wide(class);
    // Windows registers the out-of-process chooser. The interface and association-only
    // mode are also used by Chromium's LaunchDefaultAppForFileExtensionSettings.
    // Only the extension goes to the chooser; it never receives a file to launch.
    const CHOOSE_DEFAULT: u32 = 0x2004;
    unsafe {
        let clsid = CLSIDFromString(PCWSTR(class.as_ptr()))?;
        let launcher: IOpenWithLauncher = CoCreateInstance(&clsid, None, CLSCTX_LOCAL_SERVER)?;
        // The user clicked Change in Properties. Let the chooser display its own foreground UI.
        CoAllowSetForegroundWindow(&*launcher, None)?;
        let reference = AgileReference::new(&launcher)?;
        Ok(Box::new(move || {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let result = reference.resolve().and_then(|broker| {
                let hwnd = HWND(owner.raw() as *mut _);
                let result = broker.launch(hwnd, PCWSTR(extension.as_ptr()), CHOOSE_DEFAULT);
                if result == ERROR_CANCELLED.to_hresult() {
                    Ok(())
                } else {
                    result.ok()
                }
            });
            drop(reference);
            CoUninitialize();
            Ok(result?)
        }))
    }
}
#[test]
#[cfg(test)]
fn properties_effective_txt_handler_matches_windows() {
    // When this installation has a .txt association both shell queries must resolve it.
    if super::handler_progid(Path::new("probe.txt")).is_some() {
        assert!(effective_name(Path::new("probe.txt")).is_some_and(|s| !s.trim().is_empty()));
    }
}

/// Ask the shell which handler it would actually launch for this user, then resolve its display name.
pub(super) fn effective_name(path: &Path) -> Option<String> {
    use windows::Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree,
            CoUninitialize,
        },
        UI::Shell::{
            AL_EFFECTIVE, ASSOCF_INIT_FIXED_PROGID, ASSOCSTR_FRIENDLYAPPNAME, AT_FILEEXTENSION,
            ApplicationAssociationRegistration, IApplicationAssociationRegistration,
        },
    };
    let mut ext = OsString::from(".");
    ext.push(path.extension()?);
    let ext = arke_core::wide(ext);
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| {
            let association: IApplicationAssociationRegistration = CoCreateInstance(
                &ApplicationAssociationRegistration,
                None,
                CLSCTX_INPROC_SERVER,
            )
            .ok()?;
            let id = association
                .QueryCurrentDefault(PCWSTR(ext.as_ptr()), AT_FILEEXTENSION, AL_EFFECTIVE)
                .ok()?;
            let id_string = id.to_string().ok();
            CoTaskMemFree(Some(id.as_ptr().cast()));
            super::association_string(
                &arke_core::wide(id_string?),
                ASSOCF_INIT_FIXED_PROGID,
                ASSOCSTR_FRIENDLYAPPNAME,
            )
        })();
        if com.is_ok() {
            CoUninitialize();
        }
        result
    }
}
