use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::Mutex;

use dshr_plugin_host::profile::ProfilePlan;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
};

use super::invalid;

#[derive(Default)]
pub(crate) struct FileObservations(Mutex<HashMap<String, Observation>>);

#[derive(Clone, Copy)]
pub(super) enum Observation {
    Absent,
    Present(FileVersion),
}

#[derive(Clone, Copy, Eq, PartialEq, serde::Serialize)]
pub(super) struct FileVersion {
    identity: (u64, [u8; 16]),
    pub(super) length: u64,
    last_write: i64,
    last_change: i64,
}

impl FileObservations {
    pub(super) fn from_profile(profile: Option<&ProfilePlan>) -> io::Result<Option<Self>> {
        let Some(profile) = profile else {
            return Ok(None);
        };
        if profile
            .entries
            .iter()
            .rev()
            .find(|entry| entry["id"] == "fs-observation-policy")
            .is_none_or(|entry| entry["disabled"] == true)
        {
            return Ok(None);
        }
        let config = profile.enabled_config(
            "fs-observation-policy",
            "@deepseek-ai/dsh-fs-observation-policy",
        )?;
        if !config.is_null() && config.as_object().is_none_or(|fields| !fields.is_empty()) {
            return Err(invalid(
                "fs-observation-policy expects an empty configuration",
            ));
        }
        Ok(Some(Self::default()))
    }

    pub(super) fn record(&self, path: &str, observation: Observation) {
        self.0
            .lock()
            .expect("file observation state")
            .insert(path.to_owned(), observation);
    }

    pub(super) fn get(&self, path: &str) -> Option<Observation> {
        self.0
            .lock()
            .expect("file observation state")
            .get(path)
            .copied()
    }
}

impl FileVersion {
    pub(super) fn read(file: &File) -> io::Result<Self> {
        let identity = dshr_agent_core::win_file::relative::identity(file)?;
        let length = file.metadata()?.len();
        let mut basic = FILE_BASIC_INFO::default();
        // SAFETY: the borrowed handle is live and the output buffer fits FILE_BASIC_INFO.
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                (&raw mut basic).cast(),
                size_of_val(&basic) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            identity,
            length,
            last_write: basic.LastWriteTime,
            last_change: basic.ChangeTime,
        })
    }
}

// Match the locked Windows dsh-fs-local version string on the same open
// handle as the content. Node reports a DWORD volume and a 64-bit file ID.
pub fn desktop_file_version(file: &File) -> io::Result<String> {
    let data = FileVersion::read(file)?;
    let (volume, identity) = data.identity;
    let ino = u64::from_le_bytes(identity[..8].try_into().unwrap());
    let nanos = |ticks: i64| (i128::from(ticks) - 116_444_736_000_000_000) * 100;
    Ok(format!(
        "{}:{}:{}:{}:{}",
        volume as u32,
        ino,
        data.length,
        nanos(data.last_write),
        nanos(data.last_change)
    ))
}
