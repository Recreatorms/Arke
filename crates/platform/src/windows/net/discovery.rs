//! Network is a virtual shell folder. Keep its non-file devices as opaque shell items.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use windows::Win32::Devices::FunctionDiscovery::{
    IFunctionInstance, PKEY_FunctionInstance, PKEY_PNPX_GlobalIdentity, PKEY_PNPX_ID,
    PKEY_PNPX_ManufacturerUrl, PKEY_PNPX_ModelUrl, PKEY_PNPX_SerialNumber,
};
use windows::Win32::Foundation::{E_FAIL, HWND, PROPERTYKEY};
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_Devices_Aep_Manufacturer, PKEY_Devices_Aep_ModelName,
    PKEY_Devices_AepContainer_Manufacturer, PKEY_Devices_AepContainer_ModelName,
    PKEY_Devices_Category, PKEY_Devices_CategoryPlural, PKEY_Devices_DeviceManufacturer,
    PKEY_Devices_IpAddress, PKEY_Devices_Manufacturer, PKEY_Devices_ModelName,
    PKEY_Devices_ModelNumber, PKEY_Devices_PresentationUrl, PKEY_ItemTypeText,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{CoTaskMemFree, STGM_READ};
use windows::Win32::System::Variant::VariantToStringAlloc;
use windows::Win32::UI::Shell::Common::SHELLDETAILS;
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyStore, PDFF_DEFAULT, PSFormatForDisplayAlloc,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, BHID_SFObject, FOLDERID_NetworkFolder, IEnumShellItems, ILFindLastID,
    IShellFolder2, IShellItem, IShellItem2, KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI,
    SEE_MASK_INVOKEIDLIST, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHGetKnownFolderItem,
    SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY, ShellExecuteExW,
    StrRetToStrW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{Error, IUnknown, Interface, PCWSTR, PWSTR, w};

use crate::error::{NetError, PlatformError};
use crate::types::WindowRef;
use crate::windows::{fileops::Com, icons::shell_icon, to_explorer::ItemId};

/// Device properties advertised by the Windows Network folder. Missing values are common,
/// even for online devices. Treat all text and URLs as untrusted display data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceDetails {
    /// Manufacturer's display name.
    pub manufacturer: Option<String>,
    /// Model name.
    pub model: Option<String>,
    /// Model number, which can differ from the display name.
    pub model_number: Option<String>,
    /// Device presentation page.
    pub webpage: Option<String>,
    /// Hardware serial number.
    pub serial: Option<String>,
    /// Physical address formatted by Windows.
    pub mac: Option<String>,
    /// Device identifier supplied by the discovery provider.
    pub unique_id: Option<String>,
    /// IP address or addresses formatted by Windows.
    pub ip: Option<String>,
    /// Manufacturer's website.
    pub manufacturer_url: Option<String>,
    /// Product information page.
    pub model_url: Option<String>,
}

/// A computer, printer, media player or other item from Explorer's Network folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkDevice {
    /// Friendly name as shown by Windows.
    pub name: String,
    /// Localized device category supplied by the shell, or empty when unavailable.
    pub category: String,
    /// A computer's UNC server root, for browsing shares directly in Arke.
    pub path: Option<PathBuf>,
    /// The device icon Windows displays in Network, when supplied by the device provider.
    pub icon: Option<arke_core::thumbs::Thumbnail>,
    /// Metadata from the same shell item, without connecting to the device.
    pub details: DeviceDetails,
    id: String,
    item: ItemId,
}

impl NetworkDevice {
    /// Identity across refreshes, independent of the display name and enumeration order.
    pub fn id(&self) -> &str {
        &self.id
    }
}

fn shell_error(error: Error) -> NetError {
    NetError::Os(error.into())
}

fn apartment() -> Result<Com, NetError> {
    Com::init().map_err(|error| match error {
        PlatformError::Os(error) => NetError::Os(error),
        _ => shell_error(Error::from_hresult(E_FAIL)),
    })
}

/// Enumerate only the immediate children of Network. The shell's discovery providers can take
/// several seconds to answer, so call on a background thread. Each device is reported immediately.
/// Returning false from `found` stops enumeration before the next shell call.
pub fn discover_devices(mut found: impl FnMut(NetworkDevice) -> bool) -> Result<(), NetError> {
    debug_assert!(!arke_core::fs::is_ui_thread());
    let _com = apartment()?;
    // SAFETY: COM is initialized; the known-folder ID is static and we use the caller's token.
    let folder: IShellItem =
        unsafe { SHGetKnownFolderItem(&FOLDERID_NetworkFolder, KF_FLAG_DEFAULT, None) }
            .map_err(shell_error)?;
    // SAFETY: the folder and enumerator are used only on this apartment.
    let items: IEnumShellItems =
        unsafe { folder.BindToHandler(None, &BHID_EnumItems) }.map_err(shell_error)?;
    // SAFETY: this is the same Network folder whose children we are enumerating.
    let columns = unsafe { folder.BindToHandler::<_, IShellFolder2>(None, &BHID_SFObject) }.ok();
    let mut seen = HashSet::new();
    loop {
        let mut slot = [None];
        let mut fetched = 0;
        // SAFETY: the slot and count are valid for the duration of this call.
        unsafe { items.Next(&mut slot, Some(&raw mut fetched)) }.map_err(shell_error)?;
        if fetched == 0 {
            break;
        }
        let Some(item) = slot[0].take() else {
            break;
        };
        if let Some(device) = describe(&item, columns.as_ref())
            && seen.insert(device.id.clone())
            && !found(device)
        {
            break;
        }
    }
    Ok(())
}

fn describe(item: &IShellItem, columns: Option<&IShellFolder2>) -> Option<NetworkDevice> {
    // SAFETY: this item was enumerated on the calling thread, with COM still initialized.
    let name = take(unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) })?;
    // SAFETY: as above. Only a genuine UNC address is a computer, never just a friendly name.
    let parsing = take(unsafe { item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) });
    let path = parsing.as_deref().and_then(server_root).or_else(|| {
        // SAFETY: some shell providers return a namespace ID as their parsing name.
        take(unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }).and_then(|s| server_root(&s))
    });
    let item_id = ItemId::of(item)?;
    let id = if let Some(path) = &path {
        path.to_string_lossy().to_lowercase()
    } else if let Some(parsing) = parsing {
        parsing
    } else {
        // The few providers with no parsing name still distinguish same-named devices by PIDL.
        format!("pidl:{:02x?}", item_id.bytes())
    };
    Some(NetworkDevice {
        name,
        category: columns
            .and_then(|folder| network_column(folder, &item_id, 1))
            .or_else(|| category(item))
            .unwrap_or_default(),
        icon: item
            .cast()
            .ok()
            .and_then(|factory| shell_icon(&factory, 64)),
        details: device_details(item, columns, &item_id),
        path,
        id,
        item: item_id,
    })
}

fn server_root(parsing: &str) -> Option<PathBuf> {
    let server = arke_core::net::share_server(Path::new(parsing))?;
    Some(PathBuf::from(format!(r"\\{server}")))
}

/// Network Explorer supplies Category (1), MAC (5) and IP (6) columns, even for devices whose
/// property store exposes none of them. Column indices belong to this folder's
/// provider and are independent of the order in which the user displays them.
fn network_column(folder: &IShellFolder2, item: &ItemId, column: u32) -> Option<String> {
    // SAFETY: the absolute PIDL remains live throughout both shell calls below.
    let child = unsafe { ILFindLastID(item.bytes().as_ptr().cast()) }.cast_const();
    let mut details = SHELLDETAILS::default();
    // SAFETY: the enumerator produced this child of Network. The output structure is writable.
    unsafe { folder.GetDetailsOf(child, column, &raw mut details) }.ok()?;
    let mut label = details.str;
    let mut text = PWSTR::null();
    // SAFETY: StrRetToStrW consumes the returned STRRET, using the same child for offset values.
    unsafe { StrRetToStrW(&raw mut label, Some(child), &raw mut text) }.ok()?;
    take(Ok(text))
}

/// Network Explorer keeps the provider's metadata on an existing function instance.
/// Read it directly, without initiating another Function Discovery query.
fn provider_store(item: &IShellItem2) -> Option<IPropertyStore> {
    // SAFETY: this is a property of the enumerated item in the current apartment.
    let value = unsafe { item.GetProperty(&PKEY_FunctionInstance) }.ok()?;
    let instance = IUnknown::try_from(&value)
        .ok()?
        .cast::<IFunctionInstance>()
        .ok()?;
    // SAFETY: the provider and its property store are used only on this thread.
    unsafe { instance.OpenPropertyStore(STGM_READ) }.ok()
}

fn device_details(
    item: &IShellItem,
    folder: Option<&IShellFolder2>,
    pidl: &ItemId,
) -> DeviceDetails {
    let details = item.cast::<IShellItem2>().ok();
    let store = details.as_ref().and_then(provider_store);
    // SAFETY: the absolute PIDL is live throughout the property queries below.
    let child = unsafe { ILFindLastID(pidl.bytes().as_ptr().cast()) }.cast_const();
    let property = |key: PROPERTYKEY| {
        // SAFETY: the property store, shell item and key live through these calls.
        let value = unsafe {
            store
                .as_ref()
                .and_then(|store| store.GetValue(&key).ok())
                .filter(|value| !value.is_empty())
                .or_else(|| details.as_ref()?.GetProperty(&key).ok())
        };
        if let Some(value) = value
            && !value.is_empty()
            // SAFETY: the returned PROPVARIANT lives through the conversion.
            && let Some(text) = take(unsafe { PropVariantToStringAlloc(&value) })
        {
            return Some(text);
        }
        let folder = folder?;
        // SAFETY: the child was enumerated from this Network folder.
        let value = unsafe { folder.GetDetailsEx(child, &key) }.ok()?;
        // SAFETY: the returned VARIANT lives through the conversion.
        take(unsafe { VariantToStringAlloc(&value) })
    };
    DeviceDetails {
        manufacturer: [
            PKEY_Devices_Manufacturer,
            PKEY_Devices_DeviceManufacturer,
            PKEY_Devices_Aep_Manufacturer,
            PKEY_Devices_AepContainer_Manufacturer,
        ]
        .into_iter()
        .find_map(property),
        model: [
            PKEY_Devices_ModelName,
            PKEY_Devices_Aep_ModelName,
            PKEY_Devices_AepContainer_ModelName,
        ]
        .into_iter()
        .find_map(property),
        model_number: property(PKEY_Devices_ModelNumber),
        webpage: property(PKEY_Devices_PresentationUrl),
        serial: property(PKEY_PNPX_SerialNumber),
        mac: folder.and_then(|folder| network_column(folder, pidl, 5)),
        unique_id: property(PKEY_PNPX_GlobalIdentity).or_else(|| property(PKEY_PNPX_ID)),
        ip: folder
            .and_then(|folder| network_column(folder, pidl, 6))
            .or_else(|| property(PKEY_Devices_IpAddress)),
        manufacturer_url: property(PKEY_PNPX_ManufacturerUrl),
        model_url: property(PKEY_PNPX_ModelUrl),
    }
}

fn category(item: &IShellItem) -> Option<String> {
    let details: IShellItem2 = item.cast().ok()?;
    // Device categories can be multi-valued. Use the shell's localized display formatting.
    [
        PKEY_Devices_CategoryPlural,
        PKEY_Devices_Category,
        PKEY_ItemTypeText,
    ]
    .iter()
    .find_map(|key| {
        // SAFETY: the property key and details interface are valid for the call.
        let value = unsafe { details.GetProperty(key) }.ok()?;
        if value.is_empty() {
            return None;
        }
        // SAFETY: the key and its property value outlive formatting.
        take(unsafe { PSFormatForDisplayAlloc(key, &value, PDFF_DEFAULT) })
    })
}

fn take(text: windows::core::Result<PWSTR>) -> Option<String> {
    let text = text.ok()?;
    if text.is_null() {
        return None;
    }
    // SAFETY: both shell APIs above allocate a terminated string with the COM task allocator.
    let result = unsafe { text.to_string() }.ok();
    // SAFETY: we own the returned string and have copied it.
    unsafe { CoTaskMemFree(Some(text.0.cast())) };
    result.filter(|s| !s.trim().is_empty())
}

/// Invoke the device provider's default action after a user opens a non-SMB item. Background
/// thread only. Pass the original PIDL, never a command or URL derived from the display name.
pub fn open_device(device: &NetworkDevice, owner: Option<WindowRef>) -> Result<(), NetError> {
    invoke_device(device, owner, PCWSTR::null())
}

/// Open the Windows property sheet for this specific Network shell item. Background thread only.
pub fn open_device_properties(
    device: &NetworkDevice,
    owner: Option<WindowRef>,
) -> Result<(), NetError> {
    invoke_device(device, owner, w!("properties"))
}

fn invoke_device(
    device: &NetworkDevice,
    owner: Option<WindowRef>,
    verb: PCWSTR,
) -> Result<(), NetError> {
    debug_assert!(!arke_core::fs::is_ui_thread());
    let _com = apartment()?;
    let mut action = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: owner.map_or_else(HWND::default, |h| HWND(h.raw() as *mut _)),
        lpVerb: verb,
        lpIDList: device.item.bytes().as_ptr().cast_mut().cast(),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the absolute ID list is a copy from this shell and stays live during the call.
    unsafe { ShellExecuteExW(&raw mut action) }.map_err(shell_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unc_computers_go_to_the_share_browser() {
        assert_eq!(server_root(r"\\сервер\"), Some(PathBuf::from(r"\\сервер")));
        for path in [
            r"\\nas\share",
            r"\\wsl$",
            r"\\server@SSL",
            r"\\.\",
            "Friendly name",
            "::{123}",
        ] {
            assert_eq!(server_root(path), None, "{path}");
        }
    }

    #[test]
    #[ignore = "queries the actual Windows Network shell folder"]
    fn lists_the_windows_network_folder() {
        let started = std::time::Instant::now();
        let mut seen = HashSet::new();
        let mut computers = 0;
        discover_devices(|device| {
            assert!(!device.name.is_empty());
            assert!(seen.insert(device.id().to_owned()));
            if let Some(path) = &device.path {
                assert!(arke_core::net::share_server(path).is_some());
                computers += 1;
            }
            let size = device.icon.as_ref().map(|icon| {
                assert!(icon.width > 0 && icon.height > 0);
                assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
                (icon.width, icon.height)
            });
            let d = &device.details;
            let fields: Vec<_> = [
                ("manufacturer", &d.manufacturer),
                ("model", &d.model),
                ("model_number", &d.model_number),
                ("webpage", &d.webpage),
                ("serial", &d.serial),
                ("mac", &d.mac),
                ("unique_id", &d.unique_id),
                ("ip", &d.ip),
                ("manufacturer_url", &d.manufacturer_url),
                ("model_url", &d.model_url),
            ]
            .into_iter()
            .filter_map(|(name, value)| value.is_some().then_some(name))
            .collect();
            eprintln!(
                "{:?}: category {:?}, SMB {}, icon {size:?}, fields {fields:?}",
                started.elapsed(),
                device.category,
                device.path.is_some()
            );
            true
        })
        .unwrap();
        eprintln!("{} devices, {computers} computers", seen.len());
    }
}
