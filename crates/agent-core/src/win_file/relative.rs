use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, PathBuf};
use std::ptr::{self, null, null_mut};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DELETE_ON_CLOSE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
    FILE_OPEN_IF, FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION, FILE_RENAME_POSIX_SEMANTICS,
    FILE_RENAME_REPLACE_IF_EXISTS, FILE_SYNCHRONOUS_IO_NONALERT, FileRenameInformationEx,
    NtCreateFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, RtlNtStatusToDosError,
    STATUS_REPARSE_POINT_ENCOUNTERED, UNICODE_STRING,
};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_WRITE_ATTRIBUTES, FileDispositionInfo, FileIdInfo,
    GetFileInformationByHandleEx, SYNCHRONIZE, SetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use super::final_path;

const DIRECTORY_ACCESS: u32 = FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;

/// Hold each opened directory until publication, and address each entry relative to its handle.
pub struct Parent {
    handles: Vec<File>,
}

impl Parent {
    pub fn open(root: &Path, relative: &Path, create: bool) -> io::Result<Self> {
        let root_handle = OpenOptions::new()
            .access_mode(DIRECTORY_ACCESS)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(root)?;
        plain(&root_handle)?;
        if final_path(&root_handle)? != root || !root_handle.metadata()?.is_dir() {
            return Err(denied("directory changed before creating the file"));
        }
        let mut parent = Self {
            handles: vec![root_handle],
        };
        for component in relative.components() {
            let Component::Normal(name) = component else {
                return Err(denied("invalid directory component"));
            };
            let file = open_relative(
                parent.handle(),
                name,
                DIRECTORY_ACCESS,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                if create { FILE_OPEN_IF } else { FILE_OPEN },
                FILE_DIRECTORY_FILE,
            )?;
            plain(&file)?;
            parent.handles.push(file);
        }
        Ok(parent)
    }

    pub fn location(&self) -> io::Result<PathBuf> {
        final_path(self.handle())
    }

    pub fn version(&self, name: &OsStr) -> io::Result<Option<(u64, [u8; 16])>> {
        self.existing(name, false)?
            .map(|file| identity(&file))
            .transpose()
    }

    pub fn existing(&self, name: &OsStr, content: bool) -> io::Result<Option<File>> {
        let access = if content {
            FILE_GENERIC_READ
        } else {
            FILE_READ_ATTRIBUTES | SYNCHRONIZE
        };
        self.open_existing(name, access, FILE_SHARE_READ | FILE_SHARE_DELETE)
    }

    pub(crate) fn existing_attachment(&self, name: &OsStr) -> io::Result<Option<File>> {
        self.open_existing(
            name,
            FILE_GENERIC_READ | FILE_WRITE_ATTRIBUTES,
            FILE_SHARE_READ,
        )
    }

    fn open_existing(&self, name: &OsStr, access: u32, share: u32) -> io::Result<Option<File>> {
        match open_relative(self.handle(), name, access, share, FILE_OPEN, 0) {
            Ok(file) => {
                plain(&file)?;
                Ok(Some(file))
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub fn lease(&self) -> io::Result<File> {
        open_relative(
            self.handle(),
            OsStr::new(".dshr-mutation-lock"),
            DELETE | SYNCHRONIZE,
            0,
            FILE_CREATE,
            FILE_NON_DIRECTORY_FILE | FILE_DELETE_ON_CLOSE,
        )
    }

    pub(crate) fn shared_lease(&self, name: &OsStr) -> io::Result<File> {
        open_relative(
            self.handle(),
            name,
            FILE_GENERIC_WRITE | DELETE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_CREATE,
            FILE_NON_DIRECTORY_FILE | FILE_DELETE_ON_CLOSE,
        )
    }

    pub fn stage(&self) -> io::Result<Stage> {
        self.create_stage("mutation", 0, 0)
    }

    pub fn stage_with_version(&self) -> io::Result<Stage> {
        self.create_stage("mutation", 0, FILE_READ_ATTRIBUTES)
    }

    pub(crate) fn stage_attachment(&self) -> io::Result<Stage> {
        self.create_stage(
            "attachment",
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            FILE_READ_ATTRIBUTES,
        )
    }

    fn create_stage(&self, purpose: &str, share: u32, attributes: u32) -> io::Result<Stage> {
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).map_err(io::Error::other)?;
        let suffix = format!(".dshr-{purpose}-{:016x}.tmp", u64::from_le_bytes(nonce));
        let file = open_relative(
            self.handle(),
            OsStr::new(&suffix),
            FILE_GENERIC_WRITE | DELETE | attributes,
            share,
            FILE_CREATE,
            FILE_NON_DIRECTORY_FILE,
        )?;
        Ok(Stage {
            file,
            published: false,
        })
    }

    fn handle(&self) -> &File {
        self.handles.last().expect("opened workspace directory")
    }
}

pub struct Stage {
    pub file: File,
    published: bool,
}

impl Stage {
    pub fn publish(mut self, name: &OsStr, replace: bool) -> io::Result<()> {
        self.rename(name, replace)
    }

    pub fn publish_synced(mut self, name: &OsStr) -> io::Result<()> {
        self.file.sync_all()?;
        self.rename(name, false)?;
        self.file.sync_all()
    }

    pub(crate) fn publish_attachment(mut self, name: &OsStr) -> io::Result<()> {
        self.rename(name, false)?;
        readonly(&self.file).map_err(|error| {
            io::Error::new(error.kind(), format!("set attachment read-only: {error}"))
        })
    }

    pub fn rename(&mut self, name: &OsStr, replace: bool) -> io::Result<()> {
        check_name(name)?;
        let name: Vec<u16> = name.encode_wide().collect();
        let name_bytes = size_of_val(name.as_slice());
        let file_name_offset = std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName);
        let bytes = size_of::<FILE_RENAME_INFORMATION>().max(file_name_offset + name_bytes);
        let mut storage = vec![0_usize; bytes.div_ceil(size_of::<usize>())];
        let args = storage.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
        let mut status_block = IO_STATUS_BLOCK::default();
        let flags = if replace {
            FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS
        } else {
            0
        };
        // SAFETY: Aligned storage has room for the fixed header and all UTF-16 filename units.
        // A bare filename and a null RootDirectory rename within the staged file's directory.
        let status = unsafe {
            (*args).Anonymous.Flags = flags;
            (*args).FileNameLength = name_bytes as u32;
            ptr::copy_nonoverlapping(
                name.as_ptr(),
                ptr::addr_of_mut!((*args).FileName).cast(),
                name.len(),
            );
            NtSetInformationFile(
                self.file.as_raw_handle(),
                &mut status_block,
                args.cast(),
                bytes as u32,
                FileRenameInformationEx,
            )
        };
        if status < 0 {
            return Err(status_error(status));
        }
        self.published = true;
        Ok(())
    }
}

pub(crate) fn readonly(file: &File) -> io::Result<()> {
    let mut mode = file.metadata()?.permissions();
    if !mode.readonly() {
        mode.set_readonly(true);
        file.set_permissions(mode)?;
    }
    Ok(())
}

fn check_name(name: &OsStr) -> io::Result<()> {
    if Path::new(name).file_name() != Some(name)
        || name
            .encode_wide()
            .any(|unit| unit == 0 || unit == u16::from(b':'))
    {
        return Err(denied("expected a single relative filename"));
    }
    Ok(())
}

impl Drop for Stage {
    fn drop(&mut self) {
        if !self.published {
            let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
            // SAFETY: This file handle refers only to the private staged file created by this call.
            unsafe {
                SetFileInformationByHandle(
                    self.file.as_raw_handle(),
                    FileDispositionInfo,
                    (&raw const disposition).cast(),
                    size_of_val(&disposition) as u32,
                );
            }
        }
    }
}

pub fn identity(file: &File) -> io::Result<(u64, [u8; 16])> {
    let mut id = FILE_ID_INFO::default();
    // SAFETY: The output buffer has the type and size required for FileIdInfo.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of_val(&id) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok((id.VolumeSerialNumber, id.FileId.Identifier))
}

pub fn relative(root: &Path, target: &Path) -> Option<PathBuf> {
    let mut requested = target.components();
    for expected in root.components() {
        let candidate = requested.next()?;
        let left: Vec<_> = expected.as_os_str().encode_wide().collect();
        let right: Vec<_> = candidate.as_os_str().encode_wide().collect();
        // SAFETY: These pointers and lengths refer to live UTF-16 buffers.
        if unsafe {
            CompareStringOrdinal(
                left.as_ptr(),
                i32::try_from(left.len()).ok()?,
                right.as_ptr(),
                i32::try_from(right.len()).ok()?,
                1,
            )
        } != CSTR_EQUAL
        {
            return None;
        }
    }
    Some(requested.as_path().to_path_buf())
}

fn plain(file: &File) -> io::Result<()> {
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(denied("file operations cannot traverse reparse points"));
    }
    Ok(())
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn open_relative(
    parent: &File,
    name: &OsStr,
    access: u32,
    share: u32,
    disposition: u32,
    options: u32,
) -> io::Result<File> {
    check_name(name)?;
    let mut units: Vec<_> = name.encode_wide().collect();
    let length = u16::try_from(size_of_val(units.as_slice()))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "filename is too long"))?;
    let mut unicode = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: units.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &mut unicode,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        SecurityDescriptor: null_mut(),
        SecurityQualityOfService: null_mut(),
    };
    let mut status_block = IO_STATUS_BLOCK::default();
    let mut handle = null_mut();
    // SAFETY: Only a single validated relative component is passed, rooted at a live directory
    // handle. Kernel outputs go into initialized, appropriately sized locals.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &attributes,
            &mut status_block,
            null(),
            FILE_ATTRIBUTE_NORMAL,
            share,
            disposition,
            options | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        )
    };
    if status == STATUS_REPARSE_POINT_ENCOUNTERED {
        return Err(denied("file operations cannot traverse reparse points"));
    }
    if status < 0 {
        return Err(status_error(status));
    }
    // SAFETY: On success the synchronous API transfers this new handle to the caller.
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn status_error(status: i32) -> io::Error {
    // SAFETY: The conversion takes only an NTSTATUS numeric value.
    io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32)
}
