//! Per-user registration of Arke as a selectable handler for archive files.

use std::io;
use std::path::Path;

#[cfg(not(test))]
use arke_core::folder_handler::RegValue;
use arke_core::folder_handler::Registry;
use arke_core::wide;
use arke_platform::windows::registry::UserRegistry;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
#[cfg(not(test))]
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
#[cfg(not(test))]
use windows::Win32::System::Registry::RegSetKeyValueW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyValueW, RegDeleteTreeW};
use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
use windows::core::PCWSTR;

const REGISTERED: &str = r"Software\RegisteredApplications";
const APP: &str = "Arke";
const PROG_ID: &str = "Arke.Archive";
const CLASS: &str = r"Software\Classes\Arke.Archive";
const COMMAND: &str = r"Software\Classes\Arke.Archive\shell\open\command";
#[cfg(not(test))]
const CAPABILITIES: &str = r"Software\Classes\Arke.Archive\Capabilities";

// Claim archive-specific extensions. Windows uses the last extension, so claiming .gz or .xz
// would also affect standalone compressed files that Arke does not treat as tar archives.
pub(super) const EXTENSIONS: &[&str] = &[
    ".zip", ".7z", ".rar", ".tar", ".tgz", ".txz", ".tbz", ".tbz2", ".tzst",
];

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) fn command(exe: &Path) -> io::Result<String> {
    let path = exe.to_str().ok_or(io::ErrorKind::InvalidData)?;
    Ok(format!(r#""{path}" --open-archive "%1""#))
}

pub(crate) fn registered_for(exe: &Path) -> bool {
    command(exe).is_ok_and(|expected| {
        UserRegistry
            .read(COMMAND, "")
            .ok()
            .flatten()
            .and_then(|value| value.as_sz())
            .is_some_and(|actual| actual.eq_ignore_ascii_case(&expected))
    })
}

/// Register Arke as an available choice, then open the Windows chooser for the actual defaults.
#[cfg(not(test))]
pub(crate) fn configure() -> Result<()> {
    let exe = std::env::current_exe()?;
    let dir = exe
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let reg = UserRegistry;
    reg.write(CLASS, "", &RegValue::sz("Arke archive"))?;
    reg.write(COMMAND, "", &RegValue::sz(&command(&exe)?))?;
    let icon = format!(r#""{}",0"#, exe.display());
    reg.write(&format!(r"{CLASS}\DefaultIcon"), "", &RegValue::sz(&icon))?;
    reg.write(CAPABILITIES, "ApplicationName", &RegValue::sz(APP))?;
    reg.write(CAPABILITIES, "ApplicationIcon", &RegValue::sz(&icon))?;
    reg.write(
        CAPABILITIES,
        "ApplicationDescription",
        &RegValue::sz("Browse archives in Arke"),
    )?;
    for ext in EXTENSIONS {
        reg.write(
            &format!(r"{CAPABILITIES}\FileAssociations"),
            ext,
            &RegValue::sz(PROG_ID),
        )?;
        reg.write(
            &format!(r"Software\Classes\{ext}\OpenWithProgids"),
            PROG_ID,
            &RegValue {
                kind: 0,
                data: Vec::new(),
            },
        )?;
    }
    let key = wide(REGISTERED);
    let name = wide(APP);
    let value = RegValue::sz(CAPABILITIES);
    // SAFETY: strings are terminated and value.data is valid for its byte count.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            value.kind,
            Some(value.data.as_ptr().cast()),
            u32::try_from(value.data.len())?,
        )
    }
    .ok()?;
    refresh();

    // SAFETY: this is a dedicated worker and successful initialization is balanced below.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let opened = super::shell_execute("ms-settings:defaultapps?registeredAppUser=Arke", "", dir)
        .or_else(|_| super::shell_execute("ms-settings:defaultapps", "", dir));
    if com.is_ok() {
        // SAFETY: matches the successful initialization on this worker.
        unsafe { CoUninitialize() };
    }
    Ok(opened?)
}

/// Remove only Arke's entries and only when they point to the copy being uninstalled.
pub(crate) fn remove(exe: &Path) -> Result<()> {
    if !registered_for(exe) {
        return Ok(());
    }
    let reg = UserRegistry;
    for ext in EXTENSIONS {
        let key = format!(r"Software\Classes\{ext}\OpenWithProgids");
        reg.delete_value(&key, PROG_ID)?;
        let _ = reg.delete_key_if_empty(&key);
    }
    let registered = wide(REGISTERED);
    let app = wide(APP);
    let class = wide(CLASS);
    // SAFETY: the key and value names are NUL-terminated.
    let value = unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(registered.as_ptr()),
            PCWSTR(app.as_ptr()),
        )
    };
    if value != ERROR_FILE_NOT_FOUND {
        value.ok()?;
    }
    // SAFETY: the NUL-terminated key names the registered Arke class in the current user hive.
    let tree = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(class.as_ptr())) };
    if tree != ERROR_FILE_NOT_FOUND {
        tree.ok()?;
    }
    refresh();
    Ok(())
}

pub(super) fn refresh() {
    // SAFETY: an association change takes no path or item arguments.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}
