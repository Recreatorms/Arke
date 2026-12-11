//! System property handlers live on their own STA in the properties helper. The sheet stays hidden.
use std::{collections::BTreeMap, path::Path};

use crate::{properties::PropertyPage, shell::ShellError};
use PropertyPage::*;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT, WPARAM},
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IDataObject},
        UI::{
            Controls::*,
            Shell::{
                BHID_DataObject, IShellExtInit, IShellItem, IShellPropSheetExt,
                SHCreateItemFromParsingName,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, GUID, Interface, PCWSTR, PWSTR, w},
};

// The built-in Windows handlers registered for Drive and Directory. Only these handlers are
// requested; arbitrary third-party shell extensions are not loaded into the process.
const SIGNATURES: GUID = GUID::from_u128(0x7444c719_39bf_11d1_8cd9_00c04fc29d45);
const DETAILS: GUID = GUID::from_u128(0x883373c3_bf89_11d1_be35_080036b11a03);
const DRIVE: GUID = GUID::from_u128(0x5f5295e0_429f_1069_a2e2_08002b30309d);
const SECURITY: GUID = GUID::from_u128(0x1f2e5c40_9550_11ce_99d2_00aa006e086c);
const QUOTA: GUID = GUID::from_u128(0x7988b573_ec89_11cf_9c00_00aa00a14f56);
const VERSIONS: GUID = GUID::from_u128(0x596ab062_b4d2_4215_9f74_e9109b0a8153);
const CUSTOMIZE: GUID = GUID::from_u128(0xef43ecfe_2ab9_4632_bf21_58909dd177f0);

struct Child(HWND);
impl Drop for Child {
    fn drop(&mut self) {
        // SAFETY: destruction on the creating STA; the parent might already have closed.
        unsafe {
            if IsWindow(Some(self.0)).as_bool() {
                let _ = DestroyWindow(self.0);
            }
        }
    }
}
#[test]
#[cfg(test)]
#[ignore = "uses the Windows file security property sheet"]
fn permission_editor_exposes_the_native_advanced_action() {
    use crate::properties::page_content::Row;
    use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
    let temp = tempfile::tempdir().unwrap();
    unsafe { OleInitialize(None).unwrap() };
    {
        let mut sheet = Sheet::new(temp.path(), "folder", HWND::default()).unwrap();
        sheet.select(Security).unwrap();
        sheet.advanced_security_button().unwrap();
        let sections = super::property_model::read(sheet.current(), Security, false);
        assert!(sections.iter().flat_map(|s| &s.rows).any(|r|
            matches!(r, Row::Actions(actions) if actions.iter().any(|a| a.id == 1005 && a.enabled))));
    }
    unsafe { OleUninitialize() };
}

#[test]
#[ignore = "queries actual Windows property handlers"]
fn file_properties_expose_metadata_removal_and_signed_file_details() {
    unsafe {
        windows::Win32::System::Ole::OleInitialize(None).unwrap();
    }
    let path = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut sheet = Sheet::new(Path::new(&path), "file", HWND::default()).unwrap();
    use crate::properties::page_content::Row;
    for (page, button) in [(Details, 272), (Signatures, 100)] {
        sheet.select(page).unwrap();
        let data = super::property_model::read(sheet.current(), page, false);
        if page == Details {
            assert!(data.iter().flat_map(|s| &s.rows).any(|row| matches!(row, Row::Field(_,value) if value.eq_ignore_ascii_case("powershell.exe"))),"{data:?}");
        }
        assert!(
            data.iter().flat_map(|section| &section.rows).any(
                |row| matches!(row,Row::Actions(actions) if actions.iter().any(|a| a.id == button))
            ),
            "{data:?}"
        );
    }
    drop(sheet);
    unsafe {
        windows::Win32::System::Ole::OleUninitialize();
    }
}

unsafe extern "system" fn collect(page: HPROPSHEETPAGE, data: LPARAM) -> BOOL {
    // SAFETY: AddPages invokes this synchronously with our live vector.
    unsafe {
        (*(data.0 as *mut Vec<HPROPSHEETPAGE>)).push(page);
    }
    true.into()
}

unsafe extern "system" fn child_template(_: HWND, message: u32, param: LPARAM) -> i32 {
    if message == PSCB_PRECREATE {
        // SAFETY: per PSCB_PRECREATE this is a writable standard or extended dialog template.
        // Set WS_CHILD before creation so a popup cannot briefly appear above Arke.
        unsafe {
            let header = param.0 as *mut u16;
            let extended = header.read_unaligned() == 1 && header.add(1).read_unaligned() == 0xffff;
            let style = header.cast::<u32>().add(if extended { 3 } else { 0 });
            let old = style.read_unaligned();
            style.write_unaligned(
                (old & !(WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE | WS_THICKFRAME).0)
                    | WS_CHILD.0
                    | DS_CONTROL as u32,
            );
        }
    }
    0
}

fn send(hwnd: HWND, message: u32, w: usize, l: isize) -> isize {
    // SAFETY: calls target controls on this STA; callers own any buffers for this synchronous call.
    unsafe { SendMessageW(hwnd, message, Some(WPARAM(w)), Some(LPARAM(l))).0 }
}

pub(super) struct Sheet {
    sheet: Child,
    owner: Child,
    pages: BTreeMap<PropertyPage, usize>,
    active: Option<PropertyPage>,
    drive_range: std::ops::Range<usize>,
    // Retain the extensions and selection until after the property pages are destroyed.
    _extensions: Vec<IShellPropSheetExt>,
    _data: IDataObject,
}

impl Sheet {
    pub(super) fn new(path: &Path, kind: &str, parent: HWND) -> Result<Self, ShellError> {
        let name = arke_core::wide(path);
        // SAFETY: the caller initialized this STA. The shell item and data object refer to
        // exactly the supplied filesystem path. The helper creates its own owner on this STA.
        unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None)?;
            let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
            let owner = Child(CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                400,
                440,
                (!parent.0.is_null()).then_some(parent),
                None,
                None,
                None,
            )?);
            let mut handles = Vec::new();
            let mut pages = BTreeMap::new();
            let mut extensions = Vec::new();
            let groups: &[(&GUID, PropertyPage)] = if arke_core::net::is_wsl(path) {
                if kind == "folder" {
                    &[(&VERSIONS, Versions), (&CUSTOMIZE, Customize)]
                } else {
                    &[(&VERSIONS, Versions)]
                }
            } else if kind == "drive" {
                &[
                    (&DRIVE, General),
                    (&QUOTA, Quota),
                    (&CUSTOMIZE, Customize),
                    (&VERSIONS, Versions),
                    (&SECURITY, Security),
                ]
            } else if kind == "file" {
                &[
                    (&DETAILS, Details),
                    (&SIGNATURES, Signatures),
                    (&VERSIONS, Versions),
                    (&SECURITY, Security),
                ]
            } else {
                &[
                    (&CUSTOMIZE, Customize),
                    (&VERSIONS, Versions),
                    (&SECURITY, Security),
                ]
            };
            let mut drive_range = 0..0;
            for &(id, kind) in groups {
                let start = handles.len();
                let init: windows::core::Result<IShellExtInit> =
                    CoCreateInstance(id, None, CLSCTX_INPROC_SERVER);
                let Ok(init) = init else { continue };
                if init.Initialize(None, &data, None).is_err() {
                    continue;
                }
                let Ok(ext) = init.cast::<IShellPropSheetExt>() else {
                    continue;
                };
                let _ = ext.AddPages(
                    Some(collect),
                    LPARAM(std::ptr::from_mut(&mut handles) as isize),
                );
                if handles.len() > start {
                    if id == &DRIVE {
                        drive_range = start..handles.len();
                        pages.insert(General, start);
                    } else {
                        pages.insert(kind, start);
                    }
                    extensions.push(ext);
                }
            }
            if handles.is_empty() {
                return Err(ShellError::Unsupported);
            }
            let mut header = PROPSHEETHEADERW_V2 {
                dwSize: size_of::<PROPSHEETHEADERW_V2>() as u32,
                dwFlags: PSH_MODELESS | PSH_USECALLBACK | PSH_NOCONTEXTHELP,
                hwndParent: owner.0,
                pszCaption: w!("Arke"),
                nPages: handles.len() as u32,
                Anonymous3: PROPSHEETHEADERW_V2_2 {
                    phpage: handles.as_mut_ptr(),
                },
                pfnCallback: Some(child_template),
                ..Default::default()
            };
            // PropertySheet takes ownership of all accepted HPROPSHEETPAGEs.
            let handle = PropertySheetW(&raw mut header);
            if handle <= 0 {
                return Err(ShellError::Unsupported);
            }
            let sheet = Child(HWND(handle as *mut _));
            // DirectUI virtualizes the Previous Versions list while its host is hidden.
            // Give the helper an empty window region before showing its logical control tree.
            // Secondary dialogs get their own ordinary top-level windows.
            use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};
            let region = CreateRectRgn(0, 0, 0, 0);
            if region.0.is_null() || SetWindowRgn(owner.0, Some(region), false) == 0 {
                let _ = DeleteObject(region.into());
                return Err(ShellError::Unsupported);
            }
            let _ = ShowWindow(sheet.0, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(owner.0, SW_SHOWNOACTIVATE);
            let tabs = HWND(send(sheet.0, PSM_GETTABCONTROL, 0, 0) as *mut _);
            // These controls are provided by Arke. Remove their native keyboard tab stops too.
            let _ = ShowWindow(tabs, SW_HIDE);
            for id in [IDOK.0, IDCANCEL.0, 0x3021, IDHELP.0] {
                if let Ok(button) = GetDlgItem(Some(sheet.0), id) {
                    let _ = ShowWindow(button, SW_HIDE);
                }
            }
            let locale = super::system_display_locale().unwrap_or("en");
            for index in drive_range.clone() {
                let mut buf = [0u16; 128];
                let mut tab = TCITEMW {
                    mask: TCIF_TEXT,
                    pszText: PWSTR(buf.as_mut_ptr()),
                    cchTextMax: buf.len() as i32,
                    ..Default::default()
                };
                if send(
                    tabs,
                    TCM_GETITEMW,
                    index,
                    std::ptr::from_mut(&mut tab) as isize,
                ) == 0
                {
                    continue;
                }
                let title = String::from_utf16_lossy(
                    &buf[..buf.iter().position(|v| *v == 0).unwrap_or(buf.len())],
                )
                .replace('&', "");
                for page in [General, Tools, Hardware, Customize] {
                    if [locale, rust_i18n::locale().as_ref(), "en"]
                        .into_iter()
                        .any(|lang| title == rust_i18n::t!(page.key(), locale = lang))
                    {
                        pages.insert(page, index);
                    }
                }
            }
            Ok(Self {
                sheet,
                owner,
                pages,
                active: None,
                drive_range,
                _extensions: extensions,
                _data: data,
            })
        }
    }

    /// The security extension constructs its controls on posted messages after PSM_SETCURSEL.
    pub(super) fn advanced_security_button(&self) -> Result<HWND, ShellError> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        unsafe {
            loop {
                // Some shell versions nest the security controls in a child dialog.
                if let Some(button) =
                    super::property_model::advanced_security_button(self.current())
                {
                    return Ok(button);
                }
                if std::time::Instant::now() >= deadline {
                    return Err(ShellError::Unsupported);
                }
                let _ = MsgWaitForMultipleObjectsEx(None, 40, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        PostQuitMessage(msg.wParam.0 as i32);
                        return Err(ShellError::Unsupported);
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }

    pub(super) fn available_pages(&self) -> Vec<PropertyPage> {
        self.pages.keys().copied().collect()
    }

    pub(super) fn current(&self) -> HWND {
        HWND(send(self.sheet.0, PSM_GETCURRENTPAGEHWND, 0, 0) as *mut _)
    }

    pub(super) fn select(&mut self, page: PropertyPage) -> Result<(), ShellError> {
        // Some editions and language packs use a different tab caption. Identify the
        // installed drive pages by their controls when the translated caption did not match.
        if !self.pages.contains_key(&page) && matches!(page, Tools | Hardware) {
            for i in self.drive_range.clone() {
                if send(self.sheet.0, PSM_SETCURSEL, i, 0) == 0 {
                    continue;
                }
                let h = self.current();
                let known = unsafe {
                    if GetDlgItem(Some(h), 14416).is_ok() {
                        Some(Tools)
                    } else if let Ok(child) = FindWindowExW(Some(h), None, w!("#32770"), None)
                        && GetDlgItem(Some(child), 1412).is_ok()
                    {
                        Some(Hardware)
                    } else {
                        None
                    }
                };
                if let Some(kind) = known {
                    self.pages.insert(kind, i);
                }
                if known == Some(page) {
                    break;
                }
            }
            self.active = None;
        }
        let index = self.pages.get(&page).ok_or(ShellError::Unsupported)?;
        if self.active != Some(page) {
            if send(self.sheet.0, PSM_SETCURSEL, *index, 0) == 0 {
                return Err(ShellError::Unsupported);
            }
            self.active = Some(page);
        }
        Ok(())
    }

    pub(super) fn activate_existing_dialog(&self) -> bool {
        unsafe {
            let popup = GetLastActivePopup(self.owner.0);
            if popup == self.owner.0 || !IsWindowVisible(popup).as_bool() {
                return false;
            }
            let _ = SetForegroundWindow(popup);
            true
        }
    }

    pub(super) fn position_dialogs(&self, parent: HWND) {
        unsafe {
            let mut r = RECT::default();
            if GetWindowRect(parent, &mut r).is_ok() {
                let _ = SetWindowPos(
                    self.owner.0,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }

    pub(super) fn dirty(&self) -> bool {
        unsafe {
            GetDlgItem(Some(self.sheet.0), 0x3021).is_ok_and(|button| {
                windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(button).as_bool()
            })
        }
    }
    pub(super) fn apply(&self) -> bool {
        send(self.sheet.0, PSM_APPLY, 0, 0) != 0
    }
}
