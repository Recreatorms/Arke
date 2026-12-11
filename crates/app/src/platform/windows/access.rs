//! Read and update the DACL of the selected object. Retain every unedited ACE verbatim.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::OpenOptions,
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HLOCAL, LocalFree},
        Security::{Authorization::*, *},
        Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT},
    },
    core::{BOOL, PCWSTR, PWSTR},
};
mod shares;
pub(crate) use shares::{names as share_names, default_share_name, default_share_account};
pub(crate) const ARG: &str = "--apply-property-access";
pub(crate) const READ: u32 = 0x1200a9;
pub(crate) const CHANGE: u32 = 0x1301bf;
pub(crate) const FULL: u32 = 0x1f01ff;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Target {
    File(PathBuf),
    Share { folder: PathBuf, name: String },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Edit {
    Rule {
        index: Option<usize>,
        account: String,
        deny: bool,
        mask: u32,
        flags: u8,
    },
    Permissions {
        index: usize,
        masks: PermissionMasks,
        scope: u8,
        convert_inherited: bool,
    },
    Remove(usize),
    Inherit(bool),
    Owner(String),
    Publish {
        comment: String,
        limit: u32,
        grants: Vec<ShareGrant>,
        cache: u32,
    },
    ShareCache { before: u32, after: u32 },
    ShareComment {
        before: String,
        after: String,
    },
    ShareLimit {
        before: u32,
        after: u32,
    },
    Unpublish,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ShareGrant {
    pub account: String,
    pub mask: u32,
    pub deny: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Change {
    pub target: Target,
    pub version: String,
    pub edit: Edit,
}
#[derive(Clone, Debug)]
pub(crate) struct Rule {
    pub name: String,
    pub sid: String,
    pub mask: u32,
    pub flags: u8,
    pub kind: u8,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct PermissionMasks {
    pub allow: u32,
    pub deny: u32,
}
pub(crate) fn specific(mask: u32) -> u32 {
    let mut resolved = mask & 0x0fff_ffff;
    for (generic, rights) in [
        (0x80000000, 0x120089),
        (0x40000000, 0x120116),
        (0x20000000, 0x1200a0),
        (0x10000000, FULL),
    ] {
        if mask & generic != 0 {
            resolved |= rights;
        }
    }
    resolved
}

impl PermissionMasks {
    pub(crate) fn resolved(self) -> Self {
        Self {
            allow: specific(self.allow),
            deny: specific(self.deny),
        }
    }

    pub(crate) fn get(&self, deny: bool) -> u32 {
        if deny { self.deny } else { self.allow }
    }
    pub(crate) fn set(&mut self, deny: bool, value: u32) {
        if deny {
            self.deny = value
        } else {
            self.allow = value
        }
    }
}

impl Rule {
    pub(crate) fn editable(&self) -> bool {
        self.kind <= 1 && self.flags & 0x10 == 0
    }
}
#[derive(Clone, Debug)]
pub(crate) struct Access {
    pub share: Option<(String, u32, u32)>,
    pub owner: String,
    pub rules: Vec<Rule>,
    pub protected: bool,
    pub unrestricted: bool,
    pub version: String,
}
impl Access {
    /// One matrix edits ordinary entries for a single SID, origin and inheritance scope.
    /// Opaque entries and unresolved SIDs are never combined.
    pub(crate) fn same_scope(&self, a: usize, b: usize) -> bool {
        let (x, y) = (&self.rules[a], &self.rules[b]);
        a == b
            || (x.kind <= 1
                && y.kind <= 1
                && !x.sid.is_empty()
                && x.sid == y.sid
                && x.flags == y.flags)
    }
    pub(crate) fn requires_conversion(
        &self,
        index: usize,
        masks: PermissionMasks,
        scope: u8,
    ) -> bool {
        let r = &self.rules[index];
        let before = self.masks(index);
        r.flags & 16 != 0
            && (r.flags & 15 != scope
                || specific(before.allow) & !specific(masks.allow) != 0
                || specific(before.deny) & !specific(masks.deny) != 0)
    }
    pub(crate) fn masks(&self, index: usize) -> PermissionMasks {
        let mut masks = PermissionMasks::default();
        for (i, r) in self.rules.iter().enumerate() {
            if self.same_scope(index, i) {
                masks.set(r.kind == 1, masks.get(r.kind == 1) | r.mask);
            }
        }
        masks
    }
}
fn invalid() -> io::Error {
    io::Error::from_raw_os_error(87)
}
fn conflict() -> io::Error {
    io::Error::from_raw_os_error(1306)
}
struct Local(*mut std::ffi::c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(Some(HLOCAL(self.0)));
        }
    }
}
fn name(value: &str) -> io::Result<Vec<u16>> {
    if value.trim().is_empty() || value.contains('\0') {
        return Err(invalid());
    }
    Ok(arke_core::wide(value))
}
fn account_sid(account: &str) -> io::Result<Vec<u8>> {
    let wide = name(account.trim())?;
    unsafe {
        if account.starts_with("S-1-") {
            let mut sid = PSID::default();
            ConvertStringSidToSidW(PCWSTR(wide.as_ptr()), &mut sid)?;
            let _guard = Local(sid.0);
            return Ok(
                std::slice::from_raw_parts(sid.0.cast(), GetLengthSid(sid) as usize).to_vec(),
            );
        }
        let (mut length, mut domain_len, mut kind) = (0, 0, SID_NAME_USE::default());
        let first = LookupAccountNameW(
            None,
            PCWSTR(wide.as_ptr()),
            None,
            &mut length,
            None,
            &mut domain_len,
            &mut kind,
        );
        if length == 0 {
            first?;
            return Err(invalid());
        }
        let mut bytes = vec![0; length as usize];
        let mut domain = vec![0; domain_len as usize];
        LookupAccountNameW(
            None,
            PCWSTR(wide.as_ptr()),
            Some(PSID(bytes.as_mut_ptr().cast())),
            &mut length,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut domain_len,
            &mut kind,
        )?;
        Ok(bytes)
    }
}
fn identify(sid: PSID) -> (String, String) {
    if sid.0.is_null() {
        return Default::default();
    }
    unsafe {
        let mut string = PWSTR::null();
        if ConvertSidToStringSidW(sid, &mut string).is_err() {
            return Default::default();
        }
        let _guard = Local(string.0.cast());
        let raw = string.to_string().unwrap_or_default();
        let (mut len, mut dlen, mut kind) = (0, 0, SID_NAME_USE::default());
        let _ = LookupAccountSidW(None, sid, None, &mut len, None, &mut dlen, &mut kind);
        let mut user = vec![0; len as usize];
        let mut domain = vec![0; dlen as usize];
        if len == 0
            || LookupAccountSidW(
                None,
                sid,
                Some(PWSTR(user.as_mut_ptr())),
                &mut len,
                Some(PWSTR(domain.as_mut_ptr())),
                &mut dlen,
                &mut kind,
            )
            .is_err()
        {
            return (String::new(), raw);
        }
        let user = String::from_utf16_lossy(&user[..len as usize]);
        let domain = String::from_utf16_lossy(&domain[..dlen as usize]);
        (
            if domain.is_empty() {
                user
            } else {
                format!("{domain}\\{user}")
            },
            raw,
        )
    }
}

struct Descriptor {
    aces: Vec<Vec<u8>>,
    revision: u8,
    protected: bool,
    unrestricted: bool,
    owner: (String, String),
}
impl Descriptor {
    // All buffers below come from GetSecurityInfo or NetShareGetInfo and remain live through this copy.
    unsafe fn read(sd: PSECURITY_DESCRIPTOR) -> io::Result<Self> {
        if sd.0.is_null() {
            return Err(invalid());
        }
        unsafe {
            let mut present = BOOL::default();
            let mut defaulted = BOOL::default();
            let mut acl = std::ptr::null_mut();
            GetSecurityDescriptorDacl(sd, &mut present, &mut acl, &mut defaulted)?;
            let mut control = 0;
            let mut rev = 0;
            GetSecurityDescriptorControl(sd, &mut control, &mut rev)?;
            let mut owner = PSID::default();
            GetSecurityDescriptorOwner(sd, &mut owner, &mut defaulted)?;
            let mut result = Self {
                aces: vec![],
                revision: 2,
                protected: control & SE_DACL_PROTECTED.0 != 0,
                unrestricted: acl.is_null() || !present.as_bool(),
                owner: identify(owner),
            };
            if !result.unrestricted {
                result.revision = (*acl).AclRevision;
                for i in 0..(*acl).AceCount {
                    let mut ace = std::ptr::null_mut();
                    GetAce(acl, i.into(), &mut ace)?;
                    let header = &*ace.cast::<ACE_HEADER>();
                    result.aces.push(
                        std::slice::from_raw_parts(ace.cast::<u8>(), usize::from(header.AceSize))
                            .to_vec(),
                    );
                }
            }
            Ok(result)
        }
    }
    fn version(&self) -> String {
        let mut hash = Sha256::new();
        hash.update([self.revision, self.protected as u8, self.unrestricted as u8]);
        hash.update(self.owner.1.as_bytes());
        for ace in &self.aces {
            hash.update(ace);
        }
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }
    fn view(&self) -> Access {
        let rules = self
            .aces
            .iter()
            .map(|ace| {
                let (name, sid) = if ace[0] <= 1 && ace.len() >= 16 {
                    identify(PSID(ace[8..].as_ptr().cast_mut().cast()))
                } else {
                    Default::default()
                };
                Rule {
                    name,
                    sid,
                    kind: ace[0],
                    flags: ace[1],
                    mask: ace
                        .get(4..8)
                        .map_or(0, |m| u32::from_le_bytes(m.try_into().unwrap())),
                }
            })
            .collect();
        Access {
            share: None,
            owner: if self.owner.0.is_empty() {
                self.owner.1.clone()
            } else {
                self.owner.0.clone()
            },
            rules,
            protected: self.protected,
            unrestricted: self.unrestricted,
            version: self.version(),
        }
    }
    fn change(&mut self, edit: &Edit) -> io::Result<()> {
        if self.unrestricted {
            return Err(io::Error::from_raw_os_error(50));
        }
        let remove = |aces: &mut Vec<Vec<u8>>, i: usize| -> io::Result<()> {
            if !aces.get(i).is_some_and(|a| a[0] <= 1 && a[1] & 16 == 0) {
                return Err(invalid());
            }
            aces.remove(i);
            Ok(())
        };
        match edit {
            Edit::Rule {
                index,
                account,
                deny,
                mask,
                flags,
            } => {
                if *mask == 0 || flags & !15 != 0 || flags & 12 != 0 && flags & 3 == 0 {
                    return Err(invalid());
                }
                let sid = account_sid(account)?;
                let mut ace = vec![u8::from(*deny), *flags];
                ace.extend(((sid.len() + 8) as u16).to_le_bytes());
                ace.extend(mask.to_le_bytes());
                ace.extend(sid);
                if let Some(i) = index {
                    if self
                        .aces
                        .get(*i)
                        .is_some_and(|a| a[0] == ace[0] && a[1] & 16 == 0)
                    {
                        self.aces[*i] = ace;
                        return Ok(());
                    }
                    remove(&mut self.aces, *i)?;
                }
                let at = if *deny {
                    0
                } else {
                    self.aces
                        .iter()
                        .position(|a| a[1] & 16 != 0)
                        .unwrap_or(self.aces.len())
                };
                self.aces.insert(at, ace);
            }
            Edit::Permissions {
                index,
                masks,
                scope,
                convert_inherited,
            } => {
                let view = self.view();
                let rule = view
                    .rules
                    .get(*index)
                    .filter(|r| r.kind <= 1)
                    .ok_or_else(invalid)?;
                let inherited = rule.flags & 16 != 0;
                if view.requires_conversion(*index, *masks, *scope) != *convert_inherited
                    || (inherited && self.protected)
                    || scope & !15 != 0
                    || scope & 12 != 0 && scope & 3 == 0
                {
                    return Err(invalid());
                }
                if inherited && !convert_inherited {
                    let before = view.masks(*index);
                    for deny in [false, true] {
                        let added = specific(masks.get(deny)) & !specific(before.get(deny));
                        if added != 0 {
                            self.change(&Edit::Rule {
                                index: None,
                                account: rule.sid.clone(),
                                deny,
                                mask: added,
                                flags: *scope,
                            })?;
                        }
                    }
                    return Ok(());
                }
                let before = view.masks(*index).resolved();
                let wanted = masks.resolved();
                let mut additions = PermissionMasks {
                    allow: wanted.allow & !before.allow,
                    deny: wanted.deny & !before.deny,
                };
                if inherited {
                    self.change(&Edit::Inherit(false))?;
                }
                // Apply the delta to each existing entry in place. Keep ordering, unrelated
                // bits and untouched generic masks even when several ACEs contribute a right.
                for (i, r) in view.rules.iter().enumerate().rev() {
                    if !view.same_scope(*index, i) {
                        continue;
                    }
                    let deny = r.kind == 1;
                    let previous = specific(r.mask);
                    let kept = (previous & wanted.get(deny)) | additions.get(deny);
                    additions.set(deny, 0);
                    if kept == 0 && previous != 0 {
                        self.aces.remove(i);
                    } else {
                        let ace = &mut self.aces[i];
                        ace[1] = (ace[1] & !15) | *scope;
                        if previous != kept {
                            ace[4..8].copy_from_slice(&kept.to_le_bytes());
                        }
                    }
                }
                for deny in [false, true] {
                    let added = additions.get(deny);
                    if added != 0 {
                        self.change(&Edit::Rule {
                            index: None,
                            account: rule.sid.clone(),
                            deny,
                            mask: added,
                            flags: *scope,
                        })?;
                    }
                }
            }
            Edit::Remove(i) => remove(&mut self.aces, *i)?,
            Edit::Inherit(on) => {
                self.protected = !*on;
                if !on {
                    for ace in &mut self.aces {
                        ace[1] &= !16;
                    }
                }
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }
    // A DWORD-aligned ACL; opaque object, callback and inherited ACE bytes are preserved.
    fn acl(&self) -> io::Result<Vec<u32>> {
        let size = 8 + self.aces.iter().map(Vec::len).sum::<usize>();
        if size > 65535 {
            return Err(invalid());
        }
        let mut out = vec![0u32; size.div_ceil(4)];
        unsafe {
            let acl = out.as_mut_ptr().cast::<ACL>();
            InitializeAcl(acl, size as u32, ACE_REVISION(self.revision.into()))?;
            for ace in &self.aces {
                AddAce(
                    acl,
                    ACE_REVISION(self.revision.into()),
                    u32::MAX,
                    ace.as_ptr().cast(),
                    ace.len() as u32,
                )?;
            }
        }
        Ok(out)
    }
}
fn file(path: &Path, permission: u32) -> io::Result<std::fs::File> {
    OpenOptions::new()
        .access_mode(0x20000 | permission)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
}
fn descriptor(f: &std::fs::File) -> io::Result<Descriptor> {
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        GetSecurityInfo(
            HANDLE(f.as_raw_handle()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            Some(&mut sd),
        )
        .ok()?;
        let _guard = Local(sd.0);
        Descriptor::read(sd)
    }
}
pub(crate) fn read(target: &Target) -> io::Result<Access> {
    match target {
        Target::File(path) => Ok(descriptor(&file(path, 0)?)?.view()),
        Target::Share { folder, name } => shares::read(folder, name),
    }
}
pub(crate) fn apply(c: &Change) -> io::Result<()> {
    let Target::File(path) = &c.target else {
        return shares::apply(c);
    };
    let f = file(
        path,
        if matches!(c.edit, Edit::Owner(_)) {
            0x80000
        } else {
            0x40000
        },
    )?;
    let mut desc = descriptor(&f)?;
    if desc.version() != c.version {
        return Err(conflict());
    }
    let h = HANDLE(f.as_raw_handle());
    if let Edit::Owner(name) = &c.edit {
        let sid = account_sid(name)?;
        return unsafe {
            SetSecurityInfo(
                h,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                Some(PSID(sid.as_ptr().cast_mut().cast())),
                None,
                None,
                None,
            )
        }
        .ok()
        .map_err(Into::into);
    }
    desc.change(&c.edit)?;
    let acl = desc.acl()?;
    let mut info = DACL_SECURITY_INFORMATION;
    if matches!(
        c.edit,
        Edit::Inherit(_)
            | Edit::Permissions {
                convert_inherited: true,
                ..
            }
    ) {
        info |= if !desc.protected {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        } else {
            PROTECTED_DACL_SECURITY_INFORMATION
        };
    }
    unsafe {
        SetSecurityInfo(
            h,
            SE_FILE_OBJECT,
            info,
            None,
            None,
            Some(acl.as_ptr().cast()),
            None,
        )
    }
    .ok()?;
    Ok(())
}
pub(crate) fn save(change: &Change) -> Result<(), String> {
    match apply(change) {
        Ok(()) => Ok(()),
        Err(e) if matches!(e.raw_os_error().map(|n| n as u32 & 0xffff), Some(5 | 1314)) => {
            use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
            let json = serde_json::to_string(change).map_err(|e| e.to_string())?;
            let args = format!("{ARG} {}", utf8_percent_encode(&json, NON_ALPHANUMERIC));
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            #[cfg(test)]
            let exe = std::env::var_os("ARKE_PROPERTIES_TEST_BINARY").map(PathBuf::from).unwrap_or(exe);
            let code = super::run_elevated(&exe, &args).map_err(|e| e.to_string())?;
            if code == 0 {
                Ok(())
            } else {
                Err(io::Error::from_raw_os_error(code as i32).to_string())
            }
        }
        Err(e) => Err(e.to_string()),
    }
}
pub(crate) fn cli() -> ! {
    let result = std::env::args()
        .nth(2)
        .and_then(|arg| {
            serde_json::from_slice::<Change>(
                &percent_encoding::percent_decode_str(&arg).collect::<Vec<_>>(),
            )
            .ok()
        })
        .ok_or_else(invalid)
        .and_then(|c| apply(&c));
    std::process::exit(match result {
        Ok(()) => 0,
        Err(e) => e.raw_os_error().unwrap_or(1),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permission_editor_can_edit_an_inherited_entry_without_changing_its_parent() {
        let dir = tempfile::tempdir().unwrap();
        let parent = Target::File(dir.path().into());
        let snapshot = read(&parent).unwrap();
        let account = "S-1-5-32-546";
        apply(&Change {
            target: parent.clone(),
            version: snapshot.version,
            edit: Edit::Rule {
                index: None,
                account: account.into(),
                deny: false,
                mask: READ,
                flags: 3,
            },
        })
        .unwrap();
        let parent_version = read(&parent).unwrap().version;
        let child = dir.path().join("child");
        std::fs::create_dir(&child).unwrap();
        let target = Target::File(child);
        let before = read(&target).unwrap();
        let index = before
            .rules
            .iter()
            .position(|r| r.sid == account && r.flags & 16 != 0 && r.mask == READ)
            .unwrap();
        let change = Change {
            target: target.clone(),
            version: before.version,
            edit: Edit::Permissions {
                index,
                masks: PermissionMasks {
                    allow: 0x120116,
                    deny: 0,
                },
                convert_inherited: true,
                scope: before.rules[index].flags & 15,
            },
        };
        apply(&change).unwrap();
        let after = read(&target).unwrap();
        assert!(after.protected && after.rules.iter().all(|r| r.flags & 16 == 0));
        assert!(
            after
                .rules
                .iter()
                .any(|r| r.sid == account && r.mask == 0x120116)
        );
        assert_eq!(before.rules.len(), after.rules.len());
        assert!(apply(&change).is_err());
        assert_eq!(parent_version, read(&parent).unwrap().version);
    }

    #[test]
    fn permission_editor_resolves_overlapping_entries_without_touching_other_scopes() {
        let dir = tempfile::tempdir().unwrap();
        let target = Target::File(dir.path().into());
        let sid = "S-1-5-32-546";
        let write = |edit| {
            apply(&Change {
                version: read(&target).unwrap().version,
                target: target.clone(),
                edit,
            })
            .unwrap()
        };
        for (deny, mask, flags) in [(true, 2, 0), (false, 1, 0), (false, 2, 0), (false, 32, 3)] {
            write(Edit::Rule {
                index: None,
                account: sid.into(),
                deny,
                mask,
                flags,
            });
        }
        let data = read(&target).unwrap();
        let index = data
            .rules
            .iter()
            .position(|r| r.sid == sid && r.kind == 1 && r.flags == 0)
            .unwrap();
        assert_eq!(data.masks(index), PermissionMasks { allow: 3, deny: 2 });
        write(Edit::Permissions {
            index,
            masks: PermissionMasks { allow: 3, deny: 0 },
            scope: 0,
            convert_inherited: false,
        });
        let after = read(&target).unwrap();
        let index = after
            .rules
            .iter()
            .position(|r| r.sid == sid && r.flags == 0)
            .unwrap();
        assert_eq!(after.masks(index), PermissionMasks { allow: 3, deny: 0 });
        assert!(
            after
                .rules
                .iter()
                .any(|r| r.sid == sid && r.flags == 3 && r.mask == 32)
        );
    }

    #[test]
    fn permission_editor_roundtrip_and_conflict_on_real_file_and_folder() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("файл.txt");
        std::fs::write(&path, b"Arke").unwrap();
        for p in [path.as_path(), folder.path()] {
            let target = Target::File(p.to_owned());
            let before = read(&target).unwrap();
            let account = descriptor(&file(p, 0).unwrap()).unwrap().owner.1;
            let make = |version: &str, edit| Change {
                target: target.clone(),
                version: version.into(),
                edit,
            };
            let add = make(
                &before.version,
                Edit::Rule {
                    index: None,
                    account: account.clone(),
                    deny: false,
                    mask: READ,
                    flags: 0,
                },
            );
            apply(&add).unwrap();
            let added = read(&target).unwrap();
            assert_ne!(added.version, before.version);
            assert!(apply(&add).is_err());
            let i = added
                .rules
                .iter()
                .rposition(|r| r.sid == account && r.editable() && r.mask == READ)
                .unwrap();
            apply(&make(
                &added.version,
                Edit::Rule {
                    index: Some(i),
                    account,
                    deny: false,
                    mask: CHANGE,
                    flags: 0,
                },
            ))
            .unwrap();
            let edited = read(&target).unwrap();
            assert_eq!(edited.rules[i].mask, CHANGE);
            apply(&make(&edited.version, Edit::Remove(i))).unwrap();
            assert_eq!(read(&target).unwrap().version, before.version);
            if !before.protected {
                apply(&make(&before.version, Edit::Inherit(false))).unwrap();
                let unlinked = read(&target).unwrap();
                assert!(unlinked.protected && unlinked.rules.iter().all(|r| r.flags & 16 == 0));
                apply(&make(&unlinked.version, Edit::Inherit(true))).unwrap();
                assert!(!read(&target).unwrap().protected);
            }
        }
    }
}
