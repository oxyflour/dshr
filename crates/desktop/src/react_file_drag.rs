use std::{
    ffi::OsStr,
    fs::OpenOptions,
    io::{self, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use dshr_agent_core::Cancellation;
use tempfile::TempDir;
use windows::Win32::{
    Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, S_OK},
    System::{
        Com::IDataObject,
        Ole::{
            DROPEFFECT, DROPEFFECT_COPY, IDropSource, IDropSource_Impl, OleInitialize,
            OleUninitialize,
        },
        SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS},
    },
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
        Shell::{
            BHID_DataObject, IDataObjectAsyncCapability, IShellItem, SHCreateItemFromParsingName,
            SHDoDragDrop,
        },
    },
};
use windows_core::{BOOL, HRESULT, Interface, PCWSTR, implement};

pub(super) struct StagedImage {
    path: PathBuf,
    _directory: TempDir,
}

impl StagedImage {
    pub(super) fn new(name: &str, bytes: &[u8]) -> io::Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix("dshr-image-drag-")
            .tempdir()?;
        let path = directory.path().join(file_name(name));
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)?
            .write_all(bytes)?;
        Ok(Self {
            path,
            _directory: directory,
        })
    }

    pub(super) fn drag(&self, cancelled: &Cancellation) -> io::Result<bool> {
        // Run the Shell's modal loop on its own STA thread.
        let _ole = Ole::new().map_err(io::Error::other)?;
        let data = data_object(&self.path).map_err(io::Error::other)?;
        if let Ok(async_data) = data.cast::<IDataObjectAsyncCapability>() {
            unsafe { async_data.SetAsyncMode(false) }.map_err(io::Error::other)?;
        }
        if cancelled.is_cancelled() || unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } >= 0 {
            return Ok(false);
        }
        let source: IDropSource = ImageDropSource {
            cancelled: cancelled.clone(),
        }
        .into();
        let effect = unsafe { SHDoDragDrop(None, &data, &source, DROPEFFECT_COPY) }
            .map_err(io::Error::other)?;
        Ok(effect == DROPEFFECT_COPY)
    }
}

#[implement(IDropSource)]
struct ImageDropSource {
    cancelled: Cancellation,
}

impl IDropSource_Impl for ImageDropSource_Impl {
    fn QueryContinueDrag(&self, escape_pressed: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape_pressed.as_bool() || self.cancelled.is_cancelled() {
            DRAGDROP_S_CANCEL
        } else if keys.contains(MK_LBUTTON) {
            S_OK
        } else {
            DRAGDROP_S_DROP
        }
    }

    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

fn data_object(path: &Path) -> windows::core::Result<IDataObject> {
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)? };
    unsafe { item.BindToHandler(None, &BHID_DataObject) }
}

struct Ole;

impl Ole {
    fn new() -> windows::core::Result<Self> {
        unsafe {
            OleInitialize(None)?;
        }
        Ok(Self)
    }
}

impl Drop for Ole {
    fn drop(&mut self) {
        unsafe {
            OleUninitialize();
        }
    }
}

fn file_name(name: &str) -> &str {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|digit| {
            matches!(
                digit,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    if name.is_empty()
        || device
        || name.ends_with(['.', ' '])
        || OsStr::new(name).encode_wide().count() > 255
        || name
            .chars()
            .any(|character| character.is_control() || "/\\<>:\"|?*".contains(character))
    {
        "image"
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::ffi::OsStringExt;

    use windows::Win32::{
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL},
            Ole::{CF_HDROP, ReleaseStgMedium},
        },
        UI::Shell::{DragQueryFileW, HDROP},
    };

    use super::*;

    #[test]
    fn shell_drag_checks_cancellation_before_dropping() {
        let cancelled = Cancellation::default();
        let source: IDropSource = ImageDropSource {
            cancelled: cancelled.clone(),
        }
        .into();
        let released = MODIFIERKEYS_FLAGS::default();
        unsafe {
            assert_eq!(
                source.GiveFeedback(DROPEFFECT_COPY),
                DRAGDROP_S_USEDEFAULTCURSORS
            );
            assert_eq!(source.QueryContinueDrag(false, MK_LBUTTON), S_OK);
            assert_eq!(source.QueryContinueDrag(false, released), DRAGDROP_S_DROP);
            assert_eq!(
                source.QueryContinueDrag(true, MK_LBUTTON),
                DRAGDROP_S_CANCEL
            );
            cancelled.cancel();
            assert_eq!(
                source.QueryContinueDrag(false, MK_LBUTTON),
                DRAGDROP_S_CANCEL
            );
            assert_eq!(source.QueryContinueDrag(false, released), DRAGDROP_S_CANCEL);
        }
    }

    #[test]
    fn shell_drop_offers_the_original_file_and_removes_staging_afterwards() -> io::Result<()> {
        let _ole = Ole::new().map_err(io::Error::other)?;
        let bytes = br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="9"/>"#;
        let stage = StagedImage::new("原始 图像.svg", bytes)?;
        let directory = stage.path.parent().unwrap().to_owned();
        let target = directory.join("原始 图像.svg");
        let data = data_object(&stage.path).map_err(io::Error::other)?;
        let format = FORMATETC {
            cfFormat: CF_HDROP.0,
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
            ..Default::default()
        };
        let mut medium = unsafe { data.GetData(&format) }.map_err(io::Error::other)?;
        let (count, path) = unsafe {
            let drop_handle = HDROP(medium.u.hGlobal.0);
            let count = DragQueryFileW(drop_handle, u32::MAX, None);
            let length = DragQueryFileW(drop_handle, 0, None) as usize;
            let mut buffer = vec![0; length + 1];
            let written = DragQueryFileW(drop_handle, 0, Some(&mut buffer)) as usize;
            ReleaseStgMedium(&mut medium);
            (
                count,
                PathBuf::from(std::ffi::OsString::from_wide(&buffer[..written])),
            )
        };
        assert_eq!(count, 1);
        assert_eq!(path.file_name(), target.file_name());
        assert_eq!(path.canonicalize()?, target.canonicalize()?);
        assert_eq!(std::fs::read(path)?, bytes);
        drop(data);
        drop(stage);
        assert!(!directory.exists());
        for bad in [
            "../image.png",
            "AUX.png",
            "COM¹.jpg",
            "alternate.jpg:stream",
            "image.png ",
        ] {
            assert_eq!(file_name(bad), "image");
        }
        Ok(())
    }
}
