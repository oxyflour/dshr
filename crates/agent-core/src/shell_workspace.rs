use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{GENERIC_ALL, GENERIC_WRITE, LocalFree};
use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, CreateWellKnownSid, DACL_SECURITY_INFORMATION, EqualSid,
    GetAce, GetTokenInformation, TOKEN_ACCESS_MASK, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS,
    TOKEN_QUERY, TokenLogonSid, WinWorldSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES,
    FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::SystemServices::{
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_ALLOWED_CALLBACK_ACE_TYPE,
    ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE, ACCESS_ALLOWED_COMPOUND_ACE_TYPE,
    ACCESS_ALLOWED_OBJECT_ACE_TYPE,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const WRITE_RIGHTS: u32 = FILE_ADD_FILE
    | FILE_ADD_SUBDIRECTORY
    | FILE_WRITE_EA
    | FILE_DELETE_CHILD
    | FILE_WRITE_ATTRIBUTES
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | GENERIC_WRITE
    | GENERIC_ALL;

/// The upstream workspace grant can apply an inheritable Low label. Ambient
/// writes to Everyone or the current logon group would then pass the upstream
/// read-only token check, including after a one-time workspace-write grant.
pub(crate) fn check(workspace: &Path) -> io::Result<()> {
    check_directory(&workspace.canonicalize()?, "workspace")
}

pub(crate) fn node_temp_root() -> Option<PathBuf> {
    let nonempty_var = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    // The worker inherits these variables, and the locked provider uses Node's os.tmpdir().
    ["TEMP", "TMP"]
        .into_iter()
        .find_map(nonempty_var)
        .map(PathBuf::from)
        .or_else(|| {
            ["SystemRoot", "WINDIR"]
                .into_iter()
                .find_map(nonempty_var)
                .map(|root| PathBuf::from(root).join("temp"))
        })
}

pub(crate) fn node_temp_root_allows_native_write() -> bool {
    node_temp_root().is_some_and(|root| {
        root.is_absolute()
            && root
                .canonicalize()
                .is_ok_and(|dir| dir.is_dir() && check_directory(&dir, "temp root").is_ok())
    })
}

pub(crate) fn check_private_temp(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing PowerShell temp root"))?;
    check_directory(parent, "temp root")?;
    check_directory(path, "private temp")
}

fn check_directory(path: &Path, label: &str) -> io::Result<()> {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut acl: *mut ACL = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: The path buffer is terminated and both out-parameters remain live.
    let result = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    let _descriptor = Descriptor(descriptor);
    if acl.is_null() {
        return Err(unsafe_directory(label));
    }

    let token = current_process_token(TOKEN_QUERY)?;
    let logon = token_information(&token, TokenLogonSid, size_of::<TOKEN_GROUPS>())?;
    // SAFETY: GetTokenInformation initialized a TOKEN_GROUPS in aligned storage.
    let logon = unsafe { &*logon.as_ptr().cast::<TOKEN_GROUPS>() };
    if logon.GroupCount != 1 {
        return Err(io::Error::other("cannot verify the shell logon SID"));
    }
    let logon_sid = logon.Groups[0].Sid;
    let mut world = [0_u64; 9];
    let mut bytes = size_of_val(&world) as u32;
    // SAFETY: The aligned buffer can hold a well-known SID and is used only after success.
    os_result(unsafe {
        CreateWellKnownSid(
            WinWorldSid,
            null_mut(),
            world.as_mut_ptr().cast(),
            &mut bytes,
        )
    })?;
    // SAFETY: The security descriptor keeps the returned ACL and ACEs live.
    let count = unsafe { (*acl).AceCount };
    for index in 0..u32::from(count) {
        let mut ace = null_mut();
        // SAFETY: The index is within the ACL and the output pointer is live.
        os_result(unsafe { GetAce(acl, index, &mut ace) })?;
        // SAFETY: GetAce returned a valid ACE, whose first field is its header.
        let header = unsafe { &*ace.cast::<ACE_HEADER>() };
        let kind = u32::from(header.AceType);
        if !matches!(
            kind,
            ACCESS_ALLOWED_ACE_TYPE
                | ACCESS_ALLOWED_CALLBACK_ACE_TYPE
                | ACCESS_ALLOWED_OBJECT_ACE_TYPE
                | ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE
                | ACCESS_ALLOWED_COMPOUND_ACE_TYPE
        ) {
            continue;
        }
        if usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>() {
            return Err(io::Error::other(format!("invalid PowerShell {label} ACE")));
        }
        // SAFETY: The allowed ACE layouts all begin with a header and access mask.
        let mask = unsafe { (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask };
        if mask & WRITE_RIGHTS == 0 {
            continue;
        }
        if !matches!(
            kind,
            ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_ACE_TYPE
        ) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "cannot verify an object-specific write grant in the PowerShell {label} ACL"
                ),
            ));
        }
        // SAFETY: These ACE layouts place a valid SID at SidStart. The ACL and both comparison SIDs are still live.
        let ambient = unsafe {
            let sid = (&raw mut (*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast();
            EqualSid(sid, world.as_mut_ptr().cast()) != 0 || EqualSid(sid, logon_sid) != 0
        };
        if ambient {
            return Err(unsafe_directory(label));
        }
    }
    Ok(())
}

pub(super) fn current_process_token(access: TOKEN_ACCESS_MASK) -> io::Result<OwnedHandle> {
    let mut token = null_mut();
    // SAFETY: The current process pseudo-handle and output slot are valid.
    os_result(unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token) })?;
    // SAFETY: OpenProcessToken produced a live handle owned by the caller.
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

pub(super) fn token_information(
    token: &OwnedHandle,
    class: TOKEN_INFORMATION_CLASS,
    minimum_size: usize,
) -> io::Result<Vec<usize>> {
    let mut size = 0;
    // SAFETY: The first call only obtains the required buffer size.
    unsafe { GetTokenInformation(token.as_raw_handle(), class, null_mut(), 0, &mut size) };
    if (size as usize) < minimum_size {
        return Err(io::Error::other(
            "cannot read Windows shell token information",
        ));
    }
    let mut groups = vec![0_usize; (size as usize).div_ceil(size_of::<usize>())];
    let mut received = 0;
    // SAFETY: The aligned writable buffer was sized by GetTokenInformation.
    os_result(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            groups.as_mut_ptr().cast(),
            size,
            &mut received,
        )
    })?;
    if (received as usize) < minimum_size {
        return Err(io::Error::other(
            "incomplete Windows shell token information",
        ));
    }
    Ok(groups)
}

struct Descriptor(*mut c_void);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: GetNamedSecurityInfoW transfers ownership of this LocalAlloc buffer.
        unsafe { LocalFree(self.0) };
    }
}

fn os_result(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn unsafe_directory(label: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "PowerShell {label} ACL grants ambient write access to Everyone or the current logon group"
        ),
    )
}
