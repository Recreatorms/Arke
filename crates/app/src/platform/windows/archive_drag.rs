//! Presents the extracted selection using the same CF_HDROP format as local files.
use std::sync::Arc;

use windows::Win32::Foundation::{DV_E_FORMATETC, E_FAIL, E_INVALIDARG, E_NOTIMPL, S_OK};
use windows::Win32::System::Com::{
    DATADIR_GET, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC,
    IEnumSTATDATA, STGMEDIUM, TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::{CF_HDROP, DROPEFFECT_COPY};
use windows::Win32::UI::Shell::{SHCreateDataObject, SHCreateStdEnumFmtEtc};
use windows::core::{BOOL, HRESULT, Ref, implement};

use crate::archive_browser::ArchiveDrag;
use crate::shell::{DragImage, DragOutEnd, ShellError};

use super::remote_clip::{format_of, global_medium};

#[implement(IDataObject, Agile = false)]
struct Data {
    archive: Arc<ArchiveDrag>,
    /// Windows uses SetData for the drag image and drop result.
    store: IDataObject,
}

pub(super) fn drag(
    archive: Arc<ArchiveDrag>,
    image: Option<&DragImage>,
    after_lost_press: bool,
) -> Result<DragOutEnd, ShellError> {
    // SAFETY: we're on the STA running the OLE drag and create an empty store.
    let store = unsafe { SHCreateDataObject::<_, IDataObject>(None, None, None::<&IDataObject>) }
        .map_err(|error| ShellError::Io(std::io::Error::other(error)))?;
    let data: IDataObject = Data { archive, store }.into();
    let _modal = gpui_windows::begin_modal_drag();
    use arke_platform::windows::fileops;
    fileops::drag_object_out(&data, image, after_lost_press, DROPEFFECT_COPY)
        .map(|outcome| match outcome {
            Some(fileops::DragOutcome::Returned) => DragOutEnd::Returned,
            _ => DragOutEnd::Finished,
        })
        .map_err(ShellError::from)
}

impl IDataObject_Impl for Data_Impl {
    fn GetData(&self, format: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        // SAFETY: a COM caller supplies a FORMATETC valid for the duration of this call.
        let asked = unsafe { format.as_ref() }.ok_or(E_INVALIDARG)?;
        if asked.cfFormat != CF_HDROP.0 {
            // SAFETY: the same COM request is forwarded to the shell's data object.
            return unsafe { self.store.GetData(format) };
        }
        self.QueryGetData(format).ok()?;
        let paths = self.archive.paths().map_err(|error| {
            log::warn!("archive drag could not prepare files: {error}");
            windows::core::Error::from(E_FAIL)
        })?;
        global_medium(&arke_platform::windows::fileops::hdrop_bytes(paths))
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        // SAFETY: a COM caller supplies a FORMATETC valid for the duration of this call.
        let Some(asked) = (unsafe { format.as_ref() }) else {
            return E_INVALIDARG;
        };
        if asked.cfFormat != CF_HDROP.0 {
            // SAFETY: as above.
            return unsafe { self.store.QueryGetData(format) };
        }
        let supported = format_of(CF_HDROP.0, TYMED_HGLOBAL);
        if asked.dwAspect != supported.dwAspect
            || asked.lindex != supported.lindex
            || asked.tymed & supported.tymed == 0
        {
            return DV_E_FORMATETC;
        }
        S_OK
    }

    fn GetDataHere(
        &self,
        format: *const FORMATETC,
        medium: *mut STGMEDIUM,
    ) -> windows::core::Result<()> {
        // SAFETY: the caller's request and storage are passed unchanged.
        unsafe { self.store.GetDataHere(format, medium) }
    }

    fn GetCanonicalFormatEtc(&self, format: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
        // SAFETY: the caller's request and output are passed unchanged.
        unsafe { self.store.GetCanonicalFormatEtc(format, out) }
    }

    fn SetData(
        &self,
        format: *const FORMATETC,
        medium: *const STGMEDIUM,
        release: BOOL,
    ) -> windows::core::Result<()> {
        // SAFETY: the caller's data and ownership flag are passed unchanged.
        unsafe { self.store.SetData(format, medium, release.as_bool()) }
    }

    fn EnumFormatEtc(&self, direction: u32) -> windows::core::Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0.cast_unsigned() {
            return Err(E_NOTIMPL.into());
        }
        // SAFETY: the shell copies the supplied format.
        unsafe { SHCreateStdEnumFmtEtc(&[format_of(CF_HDROP.0, TYMED_HGLOBAL)]) }
    }

    fn DAdvise(
        &self,
        _: *const FORMATETC,
        _: u32,
        _: Ref<IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(E_NOTIMPL.into())
    }

    fn DUnadvise(&self, _: u32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(E_NOTIMPL.into())
    }
}
