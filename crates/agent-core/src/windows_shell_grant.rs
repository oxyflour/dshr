use std::ffi::{OsString, c_void};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use dshr_agent_core::{
    new_id,
    win_file::{physical_directory, unprefixed},
};
use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ACCESS_MODE, DENY_ACCESS, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW,
    REVOKE_ACCESS, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID,
    TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, AddMandatoryAce, CONTAINER_INHERIT_ACE,
    DACL_SECURITY_INFORMATION, EqualSid, GetAce, InitializeAcl, LABEL_SECURITY_INFORMATION,
    OBJECT_INHERIT_ACE, PSID, WinLowLabelSid, WinWorldSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetTempPathW, STANDARD_RIGHTS_WRITE,
};
use windows_sys::Win32::System::SystemServices::{
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, SYSTEM_MANDATORY_LABEL_ACE_TYPE,
    SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
};

use crate::windows_job::{same_path, write_sid};
use crate::windows_shell_token::{LocalSid, SidStorage, well_known_sid};

const INHERIT: u32 = CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE;
const WRITE_MASK: u32 = (FILE_GENERIC_WRITE | DELETE | FILE_DELETE_CHILD) & !STANDARD_RIGHTS_WRITE;

pub(super) struct WorkspaceWriteGrant {
    pub(super) workspace: String,
    pub(super) temp: String,
}

impl WorkspaceWriteGrant {
    pub(super) fn prepare(workspace: &Path, temp_root: &Path) -> io::Result<Option<Self>> {
        let Ok(root) = physical_directory(workspace).and_then(|path| unprefixed(&path)) else {
            return Ok(None);
        };
        let Ok(temp_root) = physical_directory(temp_root).and_then(|path| unprefixed(&path)) else {
            return Ok(None);
        };
        for ancestor in temp_root.ancestors() {
            if same_path(ancestor, &root)? {
                // Let the original provider report its profile-specific diagnostic.
                return Ok(None);
            }
        }
        crate::shell_workspace::check(&root)?;
        let workspace = directory_text(&root)?.to_owned();
        let temp = temp_root.join(format!("dsh-{}", new_id()?));
        let temp_name = directory_text(&temp)?.to_owned();
        fs::create_dir(&temp)?;
        let grant = Self {
            workspace,
            temp: temp_name,
        };
        crate::shell_workspace::check_private_temp(&temp)?;
        // The standing workspace grant interoperates with the locked provider. Only the
        // private temp directory is revoked and removed when the session closes.
        change(&temp, &write_sid(&grant.temp, true), true)?;
        change(&root, &write_sid(&grant.workspace, false), true)?;
        Ok(Some(grant))
    }
}

impl Drop for WorkspaceWriteGrant {
    fn drop(&mut self) {
        let path = Path::new(&self.temp);
        if physical_directory(path).is_ok() {
            let _ = change(path, &write_sid(&self.temp, true), false);
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn directory_text(path: &Path) -> io::Result<&str> {
    path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "PowerShell directory must be Unicode",
        )
    })
}

fn change(path: &Path, sid: &str, grant: bool) -> io::Result<()> {
    let mut temp = vec![0u16; 32_768];
    // SAFETY: The writable buffer has the supplied number of UTF-16 elements.
    let size = unsafe { GetTempPathW(temp.len() as u32, temp.as_mut_ptr()) } as usize;
    if size == 0 || size >= temp.len() {
        return Err(io::Error::last_os_error());
    }
    let lock_dir = PathBuf::from(OsString::from_wide(&temp[..size])).join("dsh-acl-locks");
    fs::create_dir_all(&lock_dir)?;
    let hash = Sha256::digest(directory_text(path)?.to_lowercase().as_bytes());
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(lock_dir.join(format!(
            "{:016x}.lock",
            u64::from_be_bytes(hash[..8].try_into().unwrap())
        )))?;
    // Same file and first byte as the pinned provider's LockFileEx, held through the update.
    lock.lock()?;
    let _directory = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    physical_directory(path)?;
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let sid = LocalSid::parse(sid)?;
    let mut world: SidStorage = [0; 9];
    let mut low: SidStorage = [0; 9];
    well_known_sid(WinWorldSid, &mut world)?;
    well_known_sid(WinLowLabelSid, &mut low)?;
    let world = world.as_mut_ptr().cast();
    let low = low.as_mut_ptr().cast();

    let mut dacl = null_mut();
    let mut label = null_mut();
    let mut descriptor = Allocation(null_mut());
    let information = DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;
    // SAFETY: The path is terminated and both ACL pointers are borrowed from the returned descriptor.
    os_status(unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            information,
            null_mut(),
            null_mut(),
            &mut dacl,
            &mut label,
            &mut descriptor.0,
        )
    })?;
    if dacl.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "PowerShell directory has no DACL",
        ));
    }
    if grant
        && has_ace(dacl, ACCESS_ALLOWED_ACE_TYPE, INHERIT, WRITE_MASK, sid.0)?
        && has_ace(
            dacl,
            ACCESS_DENIED_ACE_TYPE,
            CONTAINER_INHERIT_ACE,
            FILE_DELETE_CHILD,
            world,
        )?
        && has_ace(
            label,
            SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            INHERIT,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            low,
        )?
    {
        return Ok(());
    }

    let entries = if grant {
        vec![
            entry(world, DENY_ACCESS, FILE_DELETE_CHILD, CONTAINER_INHERIT_ACE),
            entry(sid.0, GRANT_ACCESS, WRITE_MASK, INHERIT),
        ]
    } else {
        vec![entry(sid.0, REVOKE_ACCESS, 0, 0)]
    };
    let mut merged = null_mut();
    // SAFETY: The descriptor owns dacl and each entry borrows a live SID.
    os_status(unsafe {
        SetEntriesInAclW(entries.len() as u32, entries.as_ptr(), dacl, &mut merged)
    })?;
    let merged = Allocation(merged.cast());
    if merged.0.is_null() {
        return Err(io::Error::other(
            "Windows returned an empty merged PowerShell ACL",
        ));
    }
    let mut label_buffer = [0u32; 16];
    let new_label = if grant {
        let acl = label_buffer.as_mut_ptr().cast();
        // SAFETY: The buffer is aligned and large enough for the ACL header and one Low label ACE.
        if unsafe { InitializeAcl(acl, size_of_val(&label_buffer) as u32, ACL_REVISION) } == 0
            || unsafe {
                AddMandatoryAce(
                    acl,
                    ACL_REVISION,
                    INHERIT,
                    SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
                    low,
                )
            } == 0
        {
            return Err(io::Error::last_os_error());
        }
        acl
    } else {
        null_mut()
    };
    // SAFETY: Both ACL buffers and the terminated path remain live for the combined update.
    os_status(unsafe {
        SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            information,
            null_mut(),
            null_mut(),
            merged.0.cast(),
            new_label,
        )
    })
}

fn entry(sid: PSID, mode: ACCESS_MODE, mask: u32, inheritance: u32) -> EXPLICIT_ACCESS_W {
    EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: mode,
        grfInheritance: inheritance,
        Trustee: TRUSTEE_W {
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.cast(),
            ..Default::default()
        },
    }
}

fn has_ace(acl: *const ACL, kind: u32, flags: u32, mask: u32, sid: PSID) -> io::Result<bool> {
    if acl.is_null() {
        return Ok(false);
    }
    // SAFETY: The non-null ACL points inside a live Windows security descriptor.
    for index in 0..u32::from(unsafe { (*acl).AceCount }) {
        let mut ace = null_mut();
        // SAFETY: The index is in bounds and the out pointer is writable.
        if unsafe { GetAce(acl, index, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: GetAce yields a live header. The three supported ACE types share the mask and inline SID layout.
        let header = unsafe { &*ace.cast::<ACE_HEADER>() };
        if u32::from(header.AceType) == kind
            && u32::from(header.AceFlags) == flags
            && usize::from(header.AceSize) >= size_of::<ACCESS_ALLOWED_ACE>() + 4
        {
            let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: The entry is one of the checked types and contains a Windows-owned inline SID.
            if unsafe {
                (*ace).Mask == mask && EqualSid((&raw mut (*ace).SidStart).cast(), sid) != 0
            } {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

struct Allocation(*mut c_void);

impl Drop for Allocation {
    fn drop(&mut self) {
        // SAFETY: The non-null pointer was allocated by a Windows ACL API with LocalAlloc.
        if !self.0.is_null() {
            unsafe { LocalFree(self.0) };
        }
    }
}

fn os_status(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}
