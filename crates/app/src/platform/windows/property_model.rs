//! Read the built-in handlers on their own STA. Control identifiers are scoped to their page.
use crate::properties::{
    PropertyPage,
    page_content::{Action, Interaction, Row, Section},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        UI::{
            Accessibility::*, Controls::*, Input::KeyboardAndMouse::IsWindowEnabled,
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, PWSTR},
};

fn send(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(h, msg, Some(WPARAM(w)), Some(LPARAM(l))).0 }
}
fn wide(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|v| *v == 0).unwrap_or(buf.len())])
}
fn text(h: HWND) -> String {
    unsafe {
        let mut buf = vec![0; GetWindowTextLengthW(h).max(0) as usize + 1];
        GetWindowTextW(h, &mut buf);
        wide(&buf)
    }
}
fn tr(key: &str) -> String {
    rust_i18n::t!(key).into_owned()
}
fn class(h: HWND) -> String {
    unsafe {
        let mut s = [0; 64];
        GetClassNameW(h, &mut s);
        wide(&s)
    }
}
fn id(h: HWND) -> i32 {
    unsafe { GetDlgCtrlID(h) }
}
fn child(h: HWND, i: i32) -> Option<HWND> {
    unsafe { GetDlgItem(Some(h), i).ok() }
}
fn descendants(h: HWND) -> Vec<HWND> {
    unsafe extern "system" fn push(h: HWND, arg: LPARAM) -> BOOL {
        unsafe {
            (*(arg.0 as *mut Vec<HWND>)).push(h);
        }
        true.into()
    }
    let mut list = Vec::new();
    unsafe {
        let _ = EnumChildWindows(Some(h), Some(push), LPARAM(&raw mut list as isize));
    }
    list
}
struct Page {
    controls: Vec<HWND>,
}
impl Page {
    fn new(h: HWND) -> Self {
        Self {
            controls: descendants(h),
        }
    }
    fn get(&self, i: i32) -> Option<HWND> {
        self.controls.iter().copied().find(|h| id(*h) == i)
    }
    fn by_class(&self, c: &str) -> Option<HWND> {
        self.controls
            .iter()
            .copied()
            .find(|h| class(*h).eq_ignore_ascii_case(c))
    }
    fn text(&self, i: i32) -> String {
        self.get(i).map(text).unwrap_or_default()
    }
    fn action(&self, i: i32) -> Option<Action> {
        let h = self.get(i)?;
        Some(Action {
            id: i,
            label: tr(match i {
                100 | 102 | 14430 => "props.details",
                272 => "props.remove_metadata",
                13105 => "device.drive_compress",
                13158 => "device.drive_index",
                14416 => "props.check",
                14420 => "props.opt",
                1420 => "menu.properties",
                1003 => "props.edit",
                1005 => "props.advanced",
                1059 => "props.share",
                1060 => "props.configure",
                1014 => "props.quota_settings",
                204 => "menu.open",
                209 => "recycle.restore",
                14177 => "props.subfolders",
                14182 => "props.choose_picture",
                14179 => "props.defaults",
                14183 => "props.choose_icon",
                _ => return None,
            }),
            enabled: unsafe { IsWindowEnabled(h).as_bool() },
        })
    }
    fn actions(&self, ids: &[i32]) -> Row {
        Row::Actions(ids.iter().filter_map(|i| self.action(*i)).collect())
    }
}
fn section(title: String, rows: Vec<Row>) -> Section {
    Section { title, rows }
}
fn combo(h: HWND) -> Vec<String> {
    (0..send(h, CB_GETCOUNT, 0, 0).max(0) as usize)
        .map(|i| {
            let len = send(h, CB_GETLBTEXTLEN, i, 0);
            if len < 0 {
                return String::new();
            }
            let mut buf = vec![0u16; len as usize + 1];
            send(h, CB_GETLBTEXT, i, buf.as_mut_ptr() as isize);
            wide(&buf)
        })
        .collect()
}
fn table(h: HWND) -> Row {
    let header = HWND(send(h, LVM_GETHEADER, 0, 0) as *mut _);
    let count = if header.0.is_null() {
        1
    } else {
        send(header, HDM_GETITEMCOUNT, 0, 0).max(1) as usize
    };
    let mut buf = [0u16; 2048];
    let mut columns: Vec<String> = (0..count)
        .map(|c| {
            buf.fill(0);
            let mut col = LVCOLUMNW {
                mask: LVCF_TEXT,
                pszText: PWSTR(buf.as_mut_ptr()),
                cchTextMax: buf.len() as i32,
                ..Default::default()
            };
            send(h, LVM_GETCOLUMNW, c, &raw mut col as isize);
            wide(&buf)
        })
        .collect();
    let rows = (0..send(h, LVM_GETITEMCOUNT, 0, 0).max(0) as usize)
        .map(|i| {
            (0..count)
                .map(|c| {
                    buf.fill(0);
                    let mut item = LVITEMW {
                        iSubItem: c as i32,
                        pszText: PWSTR(buf.as_mut_ptr()),
                        cchTextMax: buf.len() as i32,
                        ..Default::default()
                    };
                    send(h, LVM_GETITEMTEXTW, i, &raw mut item as isize);
                    wide(&buf)
                })
                .collect()
        })
        .collect();
    if id(h) == 1412 && count == 2 {
        columns = vec![tr("col.name"), tr("col.type")];
    }
    Row::Table {
        id: id(h),
        columns,
        rows,
        selected: send(h, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize)
            .try_into()
            .ok(),
    }
}
fn detail_group(list: HWND, index: usize) -> Option<String> {
    let mut item = LVITEMW {
        mask: LVIF_GROUPID,
        iItem: index as i32,
        ..Default::default()
    };
    if send(list, LVM_GETITEMW, 0, &raw mut item as isize) == 0 || item.iGroupId < 0 {
        return None;
    }
    let mut buf = [0u16; 256];
    let mut group = LVGROUP {
        cbSize: size_of::<LVGROUP>() as u32,
        mask: LVGF_HEADER,
        pszHeader: PWSTR(buf.as_mut_ptr()),
        cchHeader: buf.len() as i32,
        ..Default::default()
    };
    if send(
        list,
        LVM_GETGROUPINFO,
        item.iGroupId as usize,
        &raw mut group as isize,
    ) == -1
    {
        return None;
    }
    let header = wide(&buf);
    (!header.is_empty()).then_some(header)
}
fn template_labels(h: HWND) -> Vec<String> {
    let original = combo(h);
    if original.len() == 5 {
        [
            "props.general_items",
            "place.documents",
            "place.pictures",
            "place.music",
            "place.videos",
        ]
        .into_iter()
        .map(tr)
        .collect()
    } else {
        original
    }
}
fn select_list(h: HWND, index: usize) {
    let mut state = LVITEMW {
        stateMask: LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0),
        ..Default::default()
    };
    send(h, LVM_SETITEMSTATE, usize::MAX, &raw mut state as isize);
    state.state = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
    send(h, LVM_SETITEMSTATE, index, &raw mut state as isize);
}
const VERSIONS_LIST: i32 = 207;
fn version_items(
    p: &Page,
) -> windows::core::Result<Vec<(String, IUIAutomationSelectionItemPattern)>> {
    unsafe {
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let view = p
            .by_class("SHELLDLL_DefView")
            .ok_or_else(windows::core::Error::empty)?;
        let root = automation.ElementFromHandle(view)?;
        let list = automation.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &UIA_ListItemControlTypeId.0.into(),
        )?;
        let data = automation.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &UIA_DataItemControlTypeId.0.into(),
        )?;
        let matches = root.FindAll(
            TreeScope_Descendants,
            &automation.CreateOrCondition(&list, &data)?,
        )?;
        let mut result = Vec::new();
        for i in 0..matches.Length()? {
            let item = matches.GetElement(i)?;
            if let Ok(select) = item.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                UIA_SelectionItemPatternId,
            ) {
                let mut name = item.CurrentName()?.to_string();
                let date_column = automation.CreatePropertyCondition(
                    UIA_AutomationIdPropertyId,
                    &"System.DateModified".into(),
                )?;
                if let Ok(date) = item.FindFirst(TreeScope_Descendants, &date_column)
                    && let Ok(pattern) =
                        date.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    && let Ok(value) = pattern.CurrentValue()
                    && !value.is_empty()
                {
                    name.push_str(" · ");
                    name.push_str(&value.to_string());
                }
                result.push((name, select));
            }
        }
        Ok(result)
    }
}
fn device_location(value: String) -> String {
    if let Some((bus, rest)) = value
        .strip_prefix("Bus Number ")
        .and_then(|s| s.split_once(", Target Id "))
        && let Some((target, lun)) = rest.split_once(", LUN ")
    {
        rust_i18n::t!("props.bus_address", bus = bus, target = target, lun = lun).into_owned()
    } else {
        value
    }
}
fn security(p: &Page) -> Vec<Section> {
    let Some(list) = p.get(1000) else {
        return vec![];
    };
    if send(list, LVM_GETITEMCOUNT, 0, 0) > 0
        && send(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize) < 0
    {
        select_list(list, 0);
    }
    let mut entries = Vec::new();
    if let Some(checks) = p.get(1004) {
        for i in (0..).step_by(4) {
            let Some(name) = child(checks, i) else {
                break;
            };
            let marked =
                |col| child(checks, i + col).is_some_and(|h| send(h, STM_GETICON, 0, 0) != 0);
            entries.push((text(name), marked(1), marked(2)));
        }
    }
    if entries.len() == 7 {
        for ((name, _, _), key) in entries.iter_mut().zip([
            "props.full",
            "props.modify",
            "props.execute",
            "props.list",
            "props.read",
            "props.write",
            "props.special",
        ]) {
            *name = tr(key);
        }
    }
    let principal = table(list);
    vec![
        section(tr("props.principals"), vec![principal]),
        section(
            tr("props.permissions"),
            vec![
                Row::Rights {
                    allow: tr("props.allow"),
                    deny: tr("props.deny"),
                    entries,
                },
                p.actions(&[1003, 1005]),
            ],
        ),
    ]
}
pub(super) fn advanced_security_button(page: HWND) -> Option<HWND> {
    Page::new(page)
        .get(1005)
        .filter(|h| class(*h) == "Button" && unsafe { IsWindowEnabled(*h).as_bool() })
}
pub(super) fn read(hwnd: HWND, page: PropertyPage, is_root: bool) -> Vec<Section> {
    use PropertyPage::*;
    let p = Page::new(hwnd);
    let title = || tr(page.key());
    match page {
        Tools => [
            ("props.check_title", "props.check_desc", 14416),
            ("props.opt_title", "props.opt_desc", 14420),
        ]
        .into_iter()
        .map(|(heading, desc, id)| {
            section(tr(heading), vec![Row::Text(tr(desc)), p.actions(&[id])])
        })
        .collect(),
        Hardware => {
            let mut rows = Vec::new();
            if let Some(h) = p.get(1412) {
                rows.push(table(h));
            }
            vec![
                section(tr("home.drives"), rows),
                section(
                    tr("props.device"),
                    vec![
                        Row::Field(tr("props.vendor"), p.text(1417)),
                        Row::Field(tr("col.location"), device_location(p.text(1419))),
                        Row::Field(tr("props.status"), p.text(1415)),
                        p.actions(&[1420]),
                    ],
                ),
            ]
        }
        Security => security(&p),
        Sharing => {
            let mut sections = vec![
                section(
                    title(),
                    vec![Row::Field(p.text(1058), p.text(4406)), p.actions(&[1059])],
                ),
                section(tr("props.advanced_share"), vec![p.actions(&[1060])]),
            ];
            if p.get(1061).is_some() {
                sections.push(section(
                    tr("props.password"),
                    vec![Row::Actions(vec![Action {
                        id: 1061,
                        label: tr("props.network_center"),
                        enabled: true,
                    }])],
                ));
            }
            sections
        }
        Quota => vec![section(
            title(),
            vec![Row::Text(tr("props.quota_desc")), p.actions(&[1014])],
        )],
        Versions => {
            let mut rows = vec![Row::Text(tr("props.versions_desc"))];
            if let Ok(items) = version_items(&p) {
                let selected = items.iter().position(|(_, item)| unsafe {
                    item.CurrentIsSelected().is_ok_and(|v| v.as_bool())
                });
                rows.push(Row::Table {
                    id: VERSIONS_LIST,
                    columns: vec![],
                    rows: items.into_iter().map(|(name, _)| vec![name]).collect(),
                    selected,
                });
            }
            rows.push(p.actions(&[204, 209]));
            vec![section(title(), rows)]
        }
        Customize => {
            let mut rows = Vec::new();
            if let Some(h) = p.get(14176) {
                rows.push(Row::Choices {
                    id: 14176,
                    labels: template_labels(h),
                    selected: send(h, CB_GETCURSEL, 0, 0).try_into().ok(),
                });
            }
            if let Some(a) = p.action(14177) {
                rows.push(Row::Check(
                    a,
                    p.get(14177)
                        .is_some_and(|h| send(h, BM_GETCHECK, 0, 0) != 0),
                ));
            }
            let mut sections = vec![
                section(tr("props.template"), rows),
                section(tr("props.picture"), vec![p.actions(&[14182, 14179])]),
            ];
            if !is_root && p.get(14183).is_some() {
                sections.push(section(tr("props.folder_icon"), vec![p.actions(&[14183])]));
            }
            sections
        }
        General => {
            let mut rows = Vec::new();
            for id in [14430, 13105, 13158] {
                let Some(h) = p.get(id) else { continue };
                if unsafe { GetWindowLongW(h, GWL_STYLE) } as u32 & WS_VISIBLE.0 == 0 {
                    continue;
                }
                if let Some(action) = p.action(id) {
                    rows.push(if id == 14430 {
                        Row::Actions(vec![action])
                    } else {
                        Row::Check(action, send(h, BM_GETCHECK, 0, 0) != 0)
                    });
                }
            }
            if rows.is_empty() {
                vec![]
            } else {
                vec![section(tr("props.attributes"), rows)]
            }
        }
        Signatures => [(101, 100), (103, 102)]
            .into_iter()
            .filter_map(|(list, button)| {
                let list = p.get(list)?;
                if unsafe { GetWindowLongW(list, GWL_STYLE) } as u32 & WS_VISIBLE.0 == 0 {
                    return None;
                }
                Some(section(text(list), vec![table(list), p.actions(&[button])]))
            })
            .collect(),
        Details => {
            let mut rows = vec![];
            if let Some(h) = p.get(271)
                && let Row::Table { rows: fields, .. } = table(h)
            {
                let mut last_group = None;
                for (index, field) in fields.into_iter().enumerate() {
                    let group = detail_group(h, index);
                    if group != last_group {
                        rows.extend(group.iter().cloned().map(Row::Text));
                        last_group = group;
                    }
                    if let [key, value, ..] = &field[..] {
                        rows.push(Row::Field(key.clone(), value.clone()));
                    }
                }
            }
            if p.get(272).is_some() {
                rows.push(p.actions(&[272]));
            }
            vec![section(title(), rows)]
        }
    }
}
pub(super) fn act(hwnd: HWND, page: PropertyPage, action: &Interaction) {
    let p = Page::new(hwnd);
    match action {
        Interaction::Press(i) => {
            let Some(h) = p.get(*i) else { return };
            if !unsafe { IsWindowEnabled(h).as_bool() } {
                return;
            }
            if matches!(
                (page, *i),
                (PropertyPage::Sharing, 1061) | (PropertyPage::Details, 272)
            ) {
                let link = NMLINK {
                    hdr: NMHDR {
                        hwndFrom: h,
                        idFrom: *i as usize,
                        code: NM_CLICK,
                    },
                    ..Default::default()
                };
                send(hwnd, WM_NOTIFY, *i as usize, &raw const link as isize);
            } else if class(h) == "Button" {
                send(h, BM_CLICK, 0, 0);
            }
        }
        Interaction::Select {
            id: i,
            index,
            label,
        } => {
            if page == PropertyPage::Versions && *i == VERSIONS_LIST {
                if let Ok(items) = version_items(&p)
                    && let Some((name, item)) = items.get(*index)
                    && name == label
                {
                    unsafe {
                        let _ = item.Select();
                    }
                }
                return;
            }
            let Some(h) = p.get(*i) else { return };
            if class(h) == "ComboBox" && template_labels(h).get(*index) == Some(label) {
                send(h, CB_SETCURSEL, *index, 0);
                if let Ok(parent) = unsafe { GetParent(h) } {
                    send(
                        parent,
                        WM_COMMAND,
                        *i as usize | ((CBN_SELCHANGE as usize) << 16),
                        h.0 as isize,
                    );
                }
            } else if class(h) == "SysListView32"
                && let Row::Table { rows, .. } = table(h)
                && rows.get(*index).and_then(|r| r.first()) == Some(label)
            {
                select_list(h, *index);
            }
        }
    }
}
