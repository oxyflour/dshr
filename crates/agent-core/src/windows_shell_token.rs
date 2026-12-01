use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSidToSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, SetEntriesInAclW, TRUSTEE_IS_SID,
    TRUSTEE_IS_UNKNOWN, TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    CONTAINER_INHERIT_ACE, CreateRestrictedToken, CreateWellKnownSid, DISABLE_MAX_PRIVILEGE,
    GetLengthSid, IsValidSid, OBJECT_INHERIT_ACE, PSID, SID_AND_ATTRIBUTES, SetTokenInformation,
    TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_GROUPS,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenDefaultDacl, TokenIntegrityLevel, TokenLogonSid,
    WELL_KNOWN_SID_TYPE, WRITE_RESTRICTED, WinLowLabelSid, WinWorldSid,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
use windows_sys::Win32::System::SystemServices::SE_GROUP_INTEGRITY;

use crate::shell_workspace::{current_process_token, token_information};

pub(super) type SidStorage = [u64; 9];

pub(super) fn restricted_token(write_sids: Option<[&str; 2]>) -> io::Result<OwnedHandle> {
    let current = current_process_token(
        TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT,
    )?;
    let logon = token_information(&current, TokenLogonSid, size_of::<TOKEN_GROUPS>())?;
    // SAFETY: GetTokenInformation returned at least one TOKEN_GROUPS in aligned storage.
    let logon = unsafe { &*logon.as_ptr().cast::<TOKEN_GROUPS>() };
    if logon.GroupCount != 1 || logon.Groups[0].Sid.is_null() {
        return Err(io::Error::other("cannot determine the shell logon SID"));
    }
    let mut world = [0; 9];
    well_known_sid(WinWorldSid, &mut world)?;
    let world = world.as_mut_ptr().cast();
    let write_sids = write_sids
        .map(|[workspace, temp]| {
            Ok::<_, io::Error>([LocalSid::parse(workspace)?, LocalSid::parse(temp)?])
        })
        .transpose()?;
    let attributes = |sid| SID_AND_ATTRIBUTES {
        Sid: sid,
        Attributes: 0,
    };
    let mut restricting = Vec::with_capacity(4);
    restricting.extend([logon.Groups[0].Sid, world].map(attributes));
    if let Some([workspace, temp]) = &write_sids {
        restricting.extend([workspace.0, temp.0].map(attributes));
    }
    let mut token = null_mut();
    // SAFETY: The SID buffers are live for the call and the new handle is written to token.
    os_result(unsafe {
        CreateRestrictedToken(
            current.as_raw_handle(),
            DISABLE_MAX_PRIVILEGE | WRITE_RESTRICTED,
            0,
            null_mut(),
            0,
            null_mut(),
            restricting.len() as u32,
            restricting.as_ptr(),
            &mut token,
        )
    })?;
    // SAFETY: CreateRestrictedToken transferred ownership of the new token.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };

    #[repr(C)]
    struct IntegrityLabel {
        info: TOKEN_MANDATORY_LABEL,
        sid: SidStorage,
    }
    let mut low = IntegrityLabel {
        info: TOKEN_MANDATORY_LABEL::default(),
        sid: [0; 9],
    };
    well_known_sid(WinLowLabelSid, &mut low.sid)?;
    low.info.Label = SID_AND_ATTRIBUTES {
        Sid: low.sid.as_mut_ptr().cast(),
        Attributes: SE_GROUP_INTEGRITY as u32,
    };
    // SAFETY: The SID lives immediately after the aligned label structure.
    let size =
        size_of::<TOKEN_MANDATORY_LABEL>() as u32 + unsafe { GetLengthSid(low.info.Label.Sid) };
    // SAFETY: The live token and contiguous label buffer match the information class.
    os_result(unsafe {
        SetTokenInformation(
            token.as_raw_handle(),
            TokenIntegrityLevel,
            (&raw const low).cast(),
            size,
        )
    })?;

    let current_dacl =
        token_information(&token, TokenDefaultDacl, size_of::<TOKEN_DEFAULT_DACL>())?;
    // SAFETY: The token information contains a TOKEN_DEFAULT_DACL and its backing ACL.
    let current_acl = unsafe { (*current_dacl.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl };
    if current_acl.is_null() {
        return Err(io::Error::other(
            "restricted shell token has no default DACL",
        ));
    }
    // The private temp SID in write mode keeps new kernel objects session-scoped.
    let (default_sid, trustee_type) = write_sids
        .as_ref()
        .map_or((world, TRUSTEE_IS_WELL_KNOWN_GROUP), |[_, temp]| {
            (temp.0, TRUSTEE_IS_UNKNOWN)
        });
    let access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_ALL_ACCESS,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE,
        Trustee: TRUSTEE_W {
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: trustee_type,
            ptstrName: default_sid.cast(),
            ..Default::default()
        },
    };
    let mut dacl = TOKEN_DEFAULT_DACL::default();
    // SAFETY: The entry, current ACL and output pointer are live.
    let error = unsafe { SetEntriesInAclW(1, &access, current_acl, &mut dacl.DefaultDacl) };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    if dacl.DefaultDacl.is_null() {
        return Err(io::Error::other(
            "cannot create the default shell token DACL",
        ));
    }
    // SAFETY: SetTokenInformation copies the ACL, which SetEntriesInAclW allocated with LocalAlloc.
    let result = os_result(unsafe {
        SetTokenInformation(
            token.as_raw_handle(),
            TokenDefaultDacl,
            (&raw const dacl).cast(),
            size_of_val(&dacl) as u32,
        )
    });
    // SAFETY: This is the LocalAlloc buffer returned by SetEntriesInAclW.
    unsafe { LocalFree(dacl.DefaultDacl.cast()) };
    result?;
    Ok(token)
}

pub(super) struct LocalSid(pub(super) PSID);

impl LocalSid {
    pub(super) fn parse(value: &str) -> io::Result<Self> {
        let text: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let mut sid = null_mut();
        // SAFETY: The caller checked the SID string against the derived ASCII form.
        os_result(unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut sid) })?;
        if sid.is_null() {
            return Err(io::Error::other("the shell write SID is null"));
        }
        Ok(Self(sid))
    }
}

impl Drop for LocalSid {
    fn drop(&mut self) {
        // SAFETY: ConvertStringSidToSidW allocated this owned buffer via LocalAlloc.
        unsafe { LocalFree(self.0.cast()) };
    }
}

pub(super) fn well_known_sid(kind: WELL_KNOWN_SID_TYPE, sid: &mut SidStorage) -> io::Result<()> {
    let mut size = size_of_val(sid) as u32;
    let ptr = sid.as_mut_ptr().cast();
    // SAFETY: The aligned buffer is large enough for a well-known SID.
    os_result(unsafe { CreateWellKnownSid(kind, null_mut(), ptr, &mut size) })?;
    // SAFETY: The successful call initialized this SID.
    if unsafe { IsValidSid(ptr) } == 0 {
        return Err(io::Error::other("cannot create Windows shell SID"));
    }
    Ok(())
}

fn os_result(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
