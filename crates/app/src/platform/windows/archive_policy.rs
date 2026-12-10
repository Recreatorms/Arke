//! Local computer policy for opening archives in Arke. All writes happen in one elevated helper.

use std::fmt::Write as _;
use std::fs::{File, OpenOptions, symlink_metadata};
use std::io::{self, Write as _};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use arke_core::folder_handler::{RegValue, Registry};
use arke_core::wide;
use arke_platform::windows::registry::MachineRegistry;
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HANDLE, HLOCAL, LocalFree, WAIT_ABANDONED,
    WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::GroupPolicy::{
    CLSID_GroupPolicyObject, GPO_OPEN_LOAD_REGISTRY, GPO_SECTION_MACHINE, IGroupPolicyObject,
    REGISTRY_EXTENSION_GUID, RefreshPolicy,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::Win32::UI::Shell::FOLDERID_ProgramFiles;
use windows::core::{GUID, Owned, PCWSTR};

use super::archive_associations::{EXTENSIONS, command, refresh};

const ARG: &str = "--archive-default-policy";
const POLICY_KEY: &str = r"Software\Policies\Microsoft\Windows\System";
const POLICY_VALUE: &str = "DefaultAssociationsConfiguration";
const CLASS: &str = r"Software\Classes\Arke.Archive.Machine";
const PROG_ID: &str = "Arke.Archive.Machine";
const POLICY_FILE: &str = "ArchiveAssociations.xml";
const HANDLER_DIR: &str = "Arke Archive Handler";
const HANDLER: &str = "arke.exe";
const SNAP_IN: GUID = GUID::from_u128(0x0F6B957D_509E_11D1_A7CC_0000F87571E3);

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("Another policy already specifies the default applications.")]
    Conflict,
    #[error("Invalid machine archive handler location.")]
    Location,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Windows(#[from] windows::core::Error),
    #[error(transparent)]
    Registry(#[from] arke_core::folder_handler::Error),
}

impl Error {
    const fn code(&self) -> u8 {
        match self {
            Self::Conflict => 2,
            _ => 1,
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

/// The local policy currently loaded by Windows names Arke's XML.
pub(crate) fn enabled() -> bool {
    let own = recorded_xml().ok().flatten();
    own.is_some()
        && same_path(
            read_policy(HKEY_LOCAL_MACHINE).ok().flatten().as_deref(),
            own.as_deref(),
        )
}

/// Freeze the path passed to ShellExecute while the helper uses it. Its copy is written into
/// Program Files with freshly inherited permissions.
#[cfg(not(test))]
pub(crate) fn change(enable: bool) -> std::result::Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let _source = lock_source(&exe).map_err(|error| error.to_string())?;
    let action = if enable { "enable" } else { "disable" };
    match super::run_elevated(&exe, &format!("{ARG} {action}")) {
        Ok(0) => Ok(()),
        Ok(2) => Err(rust_i18n::t!("settings.archive_policy_conflict").into_owned()),
        Ok(_) => Err(rust_i18n::t!("settings.archive_policy_failed").into_owned()),
        Err(error) => Err(error.to_string()),
    }
}

pub(crate) fn run_cli(args: &[String]) -> Option<ExitCode> {
    if args.get(1)?.as_str() != ARG {
        return None;
    }
    let code = match args {
        [_, _, action] if !crate::paths::is_portable() && super::elevation::is_elevated() => {
            let result = match action.as_str() {
                "enable" => apply(true),
                "disable" => apply(false),
                _ => Err(Error::Location),
            };
            result.map_or_else(|error| error.code(), |()| 0)
        }
        _ => 1,
    };
    Some(ExitCode::from(code))
}

fn lock_source(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)
}

struct MachineLock(Owned<HANDLE>);

impl MachineLock {
    fn acquire() -> Result<Self> {
        let name = wide(r"Global\Arke.ArchiveDefaultPolicy");
        // SAFETY: name is NUL-terminated and no security attributes are supplied.
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }?;
        // SAFETY: CreateMutexW returned an owned mutex handle.
        let handle = unsafe { Owned::new(handle) };
        // SAFETY: handle is live and refers to a mutex.
        match unsafe { WaitForSingleObject(*handle, 15_000) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(handle)),
            _ => Err(io::Error::from(io::ErrorKind::TimedOut).into()),
        }
    }
}

impl Drop for MachineLock {
    fn drop(&mut self) {
        // SAFETY: this thread acquired the mutex and has not released it.
        let _ = unsafe { ReleaseMutex(*self.0) };
    }
}

struct Apartment;

impl Apartment {
    fn init() -> Result<Self> {
        // SAFETY: this is the one-shot helper's thread. Uninitialization is balanced on drop.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances initialization on the same thread.
        unsafe { CoUninitialize() };
    }
}

fn apply(enable: bool) -> Result<()> {
    let _lock = MachineLock::acquire()?;
    let _apartment = Apartment::init()?;
    // SAFETY: the current thread initialized COM and uses the in-process GPO class.
    let gpo: IGroupPolicyObject =
        unsafe { CoCreateInstance(&CLSID_GroupPolicyObject, None, CLSCTX_INPROC_SERVER) }?;
    // SAFETY: gpo is live and opens the local machine policy only.
    unsafe { gpo.OpenLocalMachineGPO(GPO_OPEN_LOAD_REGISTRY) }?;
    let mut section = HKEY::default();
    // SAFETY: section is a valid out parameter and GPO_SECTION_MACHINE selects a valid section.
    unsafe { gpo.GetRegistryKey(GPO_SECTION_MACHINE, &raw mut section) }?;
    // SAFETY: GetRegistryKey transfers ownership of the returned registry handle to the caller.
    let section = unsafe { Owned::new(section) };
    let current = read_policy(*section)?;
    let own = recorded_xml()?;
    if enable {
        check_policy(current.as_deref(), own.as_deref())?;
        check_policy(read_policy(HKEY_LOCAL_MACHINE)?.as_deref(), own.as_deref())?;
        let path = install_handler(own)?;
        set_policy(*section, Some(&path))?;
    } else {
        check_policy(current.as_deref(), own.as_deref())?;
        if current.is_none() {
            return Ok(());
        }
        set_policy(*section, None)?;
    }
    drop(section);
    let mut extension = REGISTRY_EXTENSION_GUID;
    let mut snap_in = SNAP_IN;
    // SAFETY: this saves only the loaded local machine GPO. The two GUIDs live through the call.
    // Use bAdd=true because deleting this setting doesn't remove the registry extension.
    unsafe { gpo.Save(true, true, &raw mut extension, &raw mut snap_in)? };
    // SAFETY: requests a background refresh of computer policy. Defaults take effect at sign-in.
    let _ = unsafe { RefreshPolicy(true) };
    refresh();
    Ok(())
}

fn read_policy(root: HKEY) -> Result<Option<PathBuf>> {
    let key = wide(POLICY_KEY);
    let name = wide(POLICY_VALUE);
    let mut data = vec![0u16; 32_768];
    let mut bytes = u32::try_from(data.len() * 2).unwrap_or_default();
    // SAFETY: the strings are terminated and data has `bytes` writable bytes.
    let status = unsafe {
        RegGetValueW(
            root,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&raw mut bytes),
        )
    };
    if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(None);
    }
    status.ok()?;
    let end = data
        .iter()
        .position(|&unit| unit == 0)
        .ok_or(Error::Location)?;
    Ok(Some(PathBuf::from(super::os_string_from_wide(
        &data[..end],
    ))))
}

fn set_policy(root: HKEY, path: Option<&Path>) -> Result<()> {
    let key = wide(POLICY_KEY);
    let name = wide(POLICY_VALUE);
    let status = if let Some(path) = path {
        let data = wide(path.as_os_str());
        let bytes = u32::try_from(data.len() * 2).map_err(io::Error::other)?;
        // SAFETY: all inputs are terminated and data includes its terminating UTF-16 zero.
        unsafe {
            RegSetKeyValueW(
                root,
                PCWSTR(key.as_ptr()),
                PCWSTR(name.as_ptr()),
                1,
                Some(data.as_ptr().cast()),
                bytes,
            )
        }
    } else {
        // SAFETY: only Arke's verified policy value is removed. The shared policy key stays.
        unsafe { RegDeleteKeyValueW(root, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr())) }
    };
    status.ok()?;
    Ok(())
}

fn same_path(left: Option<&Path>, right: Option<&Path>) -> bool {
    left.zip(right)
        .is_some_and(|(left, right)| left.as_os_str().eq_ignore_ascii_case(right.as_os_str()))
}

fn check_policy(current: Option<&Path>, own: Option<&Path>) -> Result<()> {
    if current.is_some() && !same_path(current, own) {
        return Err(Error::Conflict);
    }
    Ok(())
}

fn recorded_xml() -> Result<Option<PathBuf>> {
    Ok(MachineRegistry
        .read(CLASS, "PolicyFile")?
        .and_then(|v| v.as_sz())
        .map(PathBuf::from))
}

fn regular(path: &Path, is_dir: bool) -> Result<()> {
    let meta = symlink_metadata(path)?;
    if meta.is_dir() != is_dir || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(Error::Location);
    }
    Ok(())
}

fn create_handler_dir(path: &Path) -> Result<()> {
    // Administrators and SYSTEM own the shared installation. The Owner Rights ACE suppresses
    // implicit WRITE_DAC on new children even when an unelevated account owns the child.
    let descriptor =
        wide("O:BAD:P(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)(A;OICI;FRFX;;;AU)(A;OICI;FRFX;;;OW)");
    let mut security = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the string is terminated and security is a valid out parameter.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(descriptor.as_ptr()),
            SDDL_REVISION_1,
            &raw mut security,
            None,
        )?;
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.0,
        ..Default::default()
    };
    let folder = wide(path.as_os_str());
    // SAFETY: both the security descriptor and the UTF-16 path remain live for the call.
    let result = unsafe { CreateDirectoryW(PCWSTR(folder.as_ptr()), Some(&raw const attributes)) };
    // SAFETY: ConvertStringSecurityDescriptorToSecurityDescriptorW allocated it with LocalAlloc.
    let _ = unsafe { LocalFree(Some(HLOCAL(security.0))) };
    Ok(result?)
}

/// Publish files before the GPO points at them. An existing handler is updated atomically; an
/// update refused because it is running leaves the previous executable and policy usable.
fn install_handler(known: Option<PathBuf>) -> Result<PathBuf> {
    let root = super::known_folder(&FOLDERID_ProgramFiles).ok_or(Error::Location)?;
    regular(&root, true)?;
    let dir = root.join(HANDLER_DIR);
    let xml = dir.join(POLICY_FILE);
    let reg = MachineRegistry;
    match known {
        Some(known) if same_path(Some(&known), Some(&xml)) => regular(&dir, true)?,
        Some(_) => return Err(Error::Location),
        None => {
            create_handler_dir(&dir)?;
            if let Err(error) = reg.write(
                CLASS,
                "PolicyFile",
                &RegValue::sz(xml.to_str().ok_or(Error::Location)?),
            ) {
                let _ = std::fs::remove_dir(&dir);
                return Err(error.into());
            }
        }
    }
    let source = std::env::current_exe()?;
    let target = dir.join(HANDLER);
    if !same_path(Some(&source), Some(&target)) {
        let mut file = tempfile::NamedTempFile::new_in(&dir)?;
        io::copy(&mut lock_source(&source)?, &mut file)?;
        file.as_file().sync_all()?;
        file.persist(&target).map_err(|e| e.error)?;
    }
    let mut staged = tempfile::NamedTempFile::new_in(&dir)?;
    staged.write_all(association_xml().as_bytes())?;
    staged.persist(&xml).map_err(|e| e.error)?;
    reg.write(CLASS, "", &RegValue::sz("Arke archive"))?;
    reg.write(
        &format!(r"{CLASS}\shell\open\command"),
        "",
        &RegValue::sz(&command(&target)?),
    )?;
    let icon = format!(r#""{}",0"#, target.display());
    reg.write(&format!(r"{CLASS}\DefaultIcon"), "", &RegValue::sz(&icon))?;
    for ext in EXTENSIONS {
        reg.write(
            &format!(r"Software\Classes\{ext}\OpenWithProgids"),
            PROG_ID,
            &RegValue {
                kind: 0,
                data: Vec::new(),
            },
        )?;
    }
    Ok(xml)
}

fn association_xml() -> String {
    let mut xml =
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<DefaultAssociations>\r\n".to_owned();
    for ext in EXTENSIONS {
        let _ = writeln!(
            xml,
            "  <Association Identifier=\"{ext}\" ProgId=\"{PROG_ID}\" ApplicationName=\"Arke\" />\r"
        );
    }
    xml.push_str("</DefaultAssociations>\r\n");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[expect(
        non_snake_case,
        reason = "test name identifies the function or feature under test"
    )]
    fn TestArchivePolicy() {
        let own =
            Path::new(r"C:\Program Files\Arke Archive Handler-abc123\ArchiveAssociations.xml");
        assert!(check_policy(None, Some(own)).is_ok());
        assert!(check_policy(Some(own), Some(own)).is_ok());
        assert!(matches!(
            check_policy(Some(own), None),
            Err(Error::Conflict)
        ));
        assert!(matches!(
            check_policy(Some(Path::new(r"C:\Company\defaults.xml")), Some(own)),
            Err(Error::Conflict)
        ));
        let xml = association_xml();
        assert_eq!(xml.matches("<Association ").count(), EXTENSIONS.len());
        for ext in EXTENSIONS {
            assert!(xml.contains(&format!("Identifier=\"{ext}\" ProgId=\"{PROG_ID}\"")));
        }
    }
}
