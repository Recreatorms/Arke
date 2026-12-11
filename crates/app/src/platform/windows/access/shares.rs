use super::*;
use windows::Win32::{NetworkManagement::NetManagement::NetApiBufferFree, Storage::FileSystem::*};

pub(crate) fn default_share_name(folder: &Path) -> String {
    use std::path::{Component, Prefix};
    if let Some(name) = folder.file_name() {
        return name.to_string_lossy().into_owned();
    }
    match folder.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                char::from(letter.to_ascii_uppercase()).to_string()
            }
            _ => String::new(),
        },
        _ => String::new(),
    }
}

pub(crate) fn default_share_account() -> String {
    let sid = "S-1-1-0";
    account_sid(sid)
        .ok()
        .map(|mut bytes| identify(PSID(bytes.as_mut_ptr().cast())).0)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| sid.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_share_defaults_use_the_drive_letter_or_folder_and_local_everyone() {
        assert_eq!(default_share_name(Path::new(r"G:\")), "G");
        assert_eq!(default_share_name(Path::new(r"G:\Игры\Сохранения")), "Сохранения");
        assert_eq!(account_sid(&default_share_account()).unwrap(), account_sid("S-1-1-0").unwrap());
    }
}

fn flags(share: &[u16]) -> io::Result<u32> {
    let mut buffer = std::ptr::null_mut();
    unsafe {
        status(NetShareGetInfo(
            None,
            PCWSTR(share.as_ptr()),
            1005,
            &mut buffer,
        ))?;
        let flags = (*buffer.cast::<SHARE_INFO_1005>()).shi1005_flags;
        NetApiBufferFree(Some(buffer.cast()));
        Ok(flags)
    }
}

pub(crate) fn names(path: &Path) -> io::Result<Vec<String>> {
    let mut result = vec![];
    arke_platform::windows::net::local_shares(|kind, folder, name| {
        if kind & (STYPE_SPECIAL.0 | STYPE_MASK.0) == STYPE_DISKTREE.0
            && arke_core::path::same(folder, path)
        {
            result.push(name.to_owned());
        }
    })?;
    result.sort();
    Ok(result)
}
fn status(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}
fn descriptor(folder: &Path, share: &str) -> io::Result<(Descriptor, String, u32)> {
    let share = name(share)?;
    let mut buffer = std::ptr::null_mut();
    unsafe {
        status(NetShareGetInfo(
            None,
            PCWSTR(share.as_ptr()),
            502,
            &mut buffer,
        ))?;
        struct Buffer(*mut u8);
        impl Drop for Buffer {
            fn drop(&mut self) {
                unsafe {
                    NetApiBufferFree(Some(self.0.cast()));
                }
            }
        }
        let _guard = Buffer(buffer);
        let info = &*buffer.cast::<SHARE_INFO_502>();
        if info.shi502_type.0 & (STYPE_SPECIAL.0 | STYPE_MASK.0) != STYPE_DISKTREE.0
            || info.shi502_path.is_null()
            || !arke_core::path::same(
                Path::new(&info.shi502_path.to_string().map_err(|_| invalid())?),
                folder,
            )
        {
            return Err(conflict());
        }
        let comment = if info.shi502_remark.is_null() {
            String::new()
        } else {
            info.shi502_remark.to_string().map_err(|_| invalid())?
        };
        Ok((
            Descriptor::read(info.shi502_security_descriptor)?,
            comment,
            info.shi502_max_uses,
        ))
    }
}
pub(super) fn read(folder: &Path, share: &str) -> io::Result<Access> {
    let (d, comment, limit) = descriptor(folder, share)?;
    let mut view = d.view();
    view.share = Some((comment, limit, flags(&name(share)?)? & CSC_MASK_EXT));
    Ok(view)
}
pub(super) fn apply(change: &Change) -> io::Result<()> {
    let Target::Share {
        folder,
        name: share,
    } = &change.target
    else {
        return Err(invalid());
    };
    let mut n = name(share)?;

    let new = matches!(change.edit, Edit::Publish { .. });
    let mut desc = if let Edit::Publish { grants, .. } = &change.edit {
        if grants.is_empty()
            || !folder.is_dir()
            || !matches!(folder.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
        {
            return Err(invalid());
        }
        let mut d = Descriptor {
            aces: vec![],
            revision: 2,
            protected: false,
            unrestricted: false,
            owner: Default::default(),
        };
        for grant in grants {
            if !matches!(grant.mask, READ | CHANGE | FULL) {
                return Err(invalid());
            }
            d.change(&Edit::Rule {
                index: None,
                account: grant.account.clone(),
                deny: grant.deny,
                mask: grant.mask,
                flags: 0,
            })?;
        }
        d
    } else {
        let (d, comment, limit) = descriptor(folder, share)?;
        if d.version() != change.version {
            return Err(conflict());
        }
        match &change.edit {
            Edit::ShareCache { before, after } => {
                if !matches!(
                    *after,
                    CSC_CACHE_MANUAL_REINT | CSC_CACHE_AUTO_REINT | CSC_CACHE_VDO | CSC_CACHE_NONE
                ) {
                    return Err(invalid());
                }
                let current = flags(&n)?;
                if current & CSC_MASK_EXT != *before {
                    return Err(conflict());
                }
                let info = SHARE_INFO_1005 {
                    shi1005_flags: (current & !CSC_MASK_EXT) | after,
                };
                return status(unsafe {
                    NetShareSetInfo(
                        None,
                        PCWSTR(n.as_ptr()),
                        1005,
                        (&raw const info).cast(),
                        None,
                    )
                });
            }
            Edit::ShareComment { before, after } => {
                if before != &comment {
                    return Err(conflict());
                }
                if after.contains('\0') {
                    return Err(invalid());
                }
                let mut value = arke_core::wide(after);
                let info = SHARE_INFO_1004 {
                    shi1004_remark: PWSTR(value.as_mut_ptr()),
                };
                return status(unsafe {
                    NetShareSetInfo(
                        None,
                        PCWSTR(n.as_ptr()),
                        1004,
                        (&raw const info).cast(),
                        None,
                    )
                });
            }
            Edit::ShareLimit { before, after } => {
                if *before != limit {
                    return Err(conflict());
                }
                if *after == 0 {
                    return Err(invalid());
                }
                let info = SHARE_INFO_1006 {
                    shi1006_max_uses: *after,
                };
                return status(unsafe {
                    NetShareSetInfo(
                        None,
                        PCWSTR(n.as_ptr()),
                        1006,
                        (&raw const info).cast(),
                        None,
                    )
                });
            }
            _ => {}
        }
        d
    };
    if matches!(change.edit, Edit::Unpublish) {
        return status(unsafe { NetShareDel(None, PCWSTR(n.as_ptr()), None) });
    }
    if !new {
        match &change.edit {
            Edit::Remove(_) | Edit::Rule { flags: 0, .. } => desc.change(&change.edit)?,
            _ => return Err(invalid()),
        }
    }
    let acl = desc.acl()?;
    if !new {
        // Update just the share DACL. The server retains ownership and auditing information.
        unsafe {
            SetNamedSecurityInfoW(
                PCWSTR(n.as_ptr()),
                SE_LMSHARE,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(acl.as_ptr().cast()),
                None,
            )
        }
        .ok()?;
        return Ok(());
    }
    let mut absolute = SECURITY_DESCRIPTOR::default();
    let sd = PSECURITY_DESCRIPTOR((&raw mut absolute).cast());
    unsafe {
        InitializeSecurityDescriptor(sd, 1)?;
        SetSecurityDescriptorDacl(sd, true, Some(acl.as_ptr().cast()), false)?;
        let mut len = 0;
        let _ = MakeSelfRelativeSD(sd, None, &mut len);
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut relative = vec![0u32; (len as usize).div_ceil(4)];
        let sd = PSECURITY_DESCRIPTOR(relative.as_mut_ptr().cast());
        MakeSelfRelativeSD(
            PSECURITY_DESCRIPTOR((&raw mut absolute).cast()),
            Some(sd),
            &mut len,
        )?;
        let Edit::Publish {
            comment,
            limit,
            cache,
            ..
        } = &change.edit
        else {
            return Err(invalid());
        };
        if comment.contains('\0') || *limit == 0 {
            return Err(invalid());
        }
        if *cache != CSC_CACHE_MANUAL_REINT {
            // New-SmbShare sets the ACL and offline policy in the same creation request.
            let mode = match *cache {
                CSC_CACHE_NONE => "None",
                CSC_CACHE_AUTO_REINT => "Documents",
                CSC_CACHE_VDO => "Programs",
                _ => return Err(invalid()),
            };
            let mut sddl = PWSTR::null();
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                1,
                DACL_SECURITY_INFORMATION,
                &mut sddl,
                None,
            )?;
            let _guard = Local(sddl.0.cast());
            let payload = serde_json::json!({"Name":share, "Path":folder, "Description":comment,
                "Limit": if *limit == u32::MAX {0} else {*limit}, "Mode":mode, "Acl":sddl.to_string().map_err(io::Error::other)?});
            let script = r#"
$ErrorActionPreference='Stop'
try {
    Import-Module (Join-Path $PSHOME 'Modules\SmbShare\SmbShare.psd1')
    $p = ConvertFrom-Json $env:ARKE_SHARE_REQUEST
    SmbShare\New-SmbShare -Name $p.Name -Path $p.Path -Description $p.Description -ConcurrentUserLimit $p.Limit -CachingMode $p.Mode -SecurityDescriptor $p.Acl -Confirm:$false | Out-Null
} catch {
    $code = $_.Exception.ErrorData.Error_Code
    if (!$code) { $code = $_.Exception.HResult -band 65535 }
    if (!$code) { $code = 1 }
    exit $code
}"#;
            let output = crate::platform::windows::system_powershell()?
                .env("ARKE_SHARE_REQUEST", payload.to_string())
                .arg(script)
                .output()?;
            return status(output.status.code().unwrap_or(1) as u32);
        }
        let mut path = arke_core::wide(folder);
        let mut remark = arke_core::wide(comment);
        let info = SHARE_INFO_502 {
            shi502_remark: PWSTR(remark.as_mut_ptr()),
            shi502_netname: PWSTR(n.as_mut_ptr()),
            shi502_type: STYPE_DISKTREE,
            shi502_max_uses: *limit,
            shi502_path: PWSTR(path.as_mut_ptr()),
            shi502_security_descriptor: sd,
            ..Default::default()
        };
        status(NetShareAdd(None, 502, (&raw const info).cast(), None))
    }
}
