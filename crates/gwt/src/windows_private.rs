//! "Only this user" on Windows: the counterpart of owned 0700 and 0600 files.
//!
//! What gwt creates here names this user alone. What gwt checks may also name
//! SYSTEM and Administrators, who, like root on Unix, can read everything on
//! the PC anyway. Any other name in the list is refused, never repaired.

use std::{ffi::c_void, fs::File, io, os::windows::io::AsRawHandle, path::Path};
use windows::{
    core::{Owned, HSTRING, PWSTR},
    Win32::{
        Foundation::{LocalFree, HANDLE, HLOCAL, WIN32_ERROR},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                GetSecurityInfo, SDDL_REVISION_1, SE_OBJECT_TYPE,
            },
            EqualSid, GetAce, GetTokenInformation, IsWellKnownSid, TokenUser,
            WinBuiltinAdministratorsSid, WinLocalSystemSid, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
            DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
            SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        },
        Storage::FileSystem::{
            CreateDirectoryW, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
            BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

const ACCESS_ALLOWED: u8 = 0;
const ACCESS_DENIED: u8 = 1;

/// The SID of the user this process runs as, inside the token's own buffer.
struct CurrentUser(Vec<u64>);

impl CurrentUser {
    fn new() -> io::Result<Self> {
        // SAFETY: the current process is valid, token is writable, and Owned
        // takes ownership only after OpenProcessToken returns a valid handle.
        let token = unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
            Owned::new(token)
        };
        let mut length = 0;
        // SAFETY: a null buffer only asks for the required size.
        let _ = unsafe { GetTokenInformation(*token, TokenUser, None, 0, &mut length) };
        // u64 keeps TOKEN_USER, which starts with a pointer, aligned.
        let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
        if buffer.is_empty() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the buffer holds at least `length` writable bytes.
        unsafe {
            GetTokenInformation(
                *token,
                TokenUser,
                Some(buffer.as_mut_ptr().cast()),
                length,
                &mut length,
            )?;
        }
        Ok(Self(buffer))
    }

    fn sid(&self) -> PSID {
        // SAFETY: `new` filled the aligned buffer with a TOKEN_USER, whose SID
        // points into the same buffer.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn text(&self) -> io::Result<String> {
        let mut text = PWSTR::null();
        // SAFETY: the SID is valid, and the returned string is freed below.
        unsafe {
            ConvertSidToStringSidW(self.sid(), &mut text)?;
            let result = text.to_string().map_err(io::Error::other);
            LocalFree(Some(HLOCAL(text.0.cast())));
            result
        }
    }

    /// This user, or an account that can read everything on the PC anyway.
    fn trusts(&self, sid: PSID) -> bool {
        // SAFETY: the caller passes a SID from a live security descriptor.
        unsafe {
            EqualSid(self.sid(), sid).is_ok()
                || IsWellKnownSid(sid, WinLocalSystemSid).as_bool()
                || IsWellKnownSid(sid, WinBuiltinAdministratorsSid).as_bool()
        }
    }
}

/// Full access for this user, nothing for anyone else, nothing inherited.
pub(crate) struct PrivateDescriptor(PSECURITY_DESCRIPTOR);

impl PrivateDescriptor {
    /// `inherit` holds the SDDL flags handed down to new children, if any.
    pub(crate) fn new(inherit: &str) -> io::Result<Self> {
        Self::with_entries(inherit, "")
    }

    fn with_entries(inherit: &str, more: &str) -> io::Result<Self> {
        let user = CurrentUser::new()?.text()?;
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the text outlives the call; Drop frees what it returns.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(format!("D:P(A;{inherit};GA;;;{user}){more}")),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )?;
        }
        Ok(Self(descriptor))
    }

    /// Valid only while `self` lives.
    pub(crate) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0 .0,
            bInheritHandle: false.into(),
        }
    }
}

impl Drop for PrivateDescriptor {
    fn drop(&mut self) {
        // SAFETY: the conversion allocated this descriptor with LocalAlloc.
        unsafe { LocalFree(Some(HLOCAL(self.0 .0))) };
    }
}

/// Create one directory whose files and subdirectories are private as well. An
/// existing one is the ordinary `AlreadyExists`.
pub(crate) fn create_directory(path: &Path) -> io::Result<()> {
    let descriptor = PrivateDescriptor::new("OICI")?;
    // SAFETY: the attributes and the path outlive the call.
    unsafe {
        CreateDirectoryW(
            &HSTRING::from(path.as_os_str()),
            Some(&descriptor.attributes()),
        )
    }
    // The plain conversion keeps the HRESULT, whose kind `io::Error` cannot tell.
    .map_err(|error| match WIN32_ERROR::from_error(&error) {
        Some(code) => io::Error::from_raw_os_error(code.0 as i32),
        None => error.into(),
    })
}

/// Whether the owner and every entry of the access list are trusted. Entries
/// that only children would inherit count too, since those files are ours.
pub(crate) fn is_private(handle: HANDLE, kind: SE_OBJECT_TYPE) -> io::Result<bool> {
    struct Descriptor(PSECURITY_DESCRIPTOR);
    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: GetSecurityInfo allocated it with LocalAlloc, or it is null.
            unsafe { LocalFree(Some(HLOCAL(self.0 .0))) };
        }
    }

    let user = CurrentUser::new()?;
    let mut owner = PSID::default();
    let mut list: *mut ACL = std::ptr::null_mut();
    let mut descriptor = Descriptor(PSECURITY_DESCRIPTOR::default());
    // SAFETY: the handle is live and every out pointer is writable. `owner` and
    // `list` point into the descriptor, which lives until this function ends.
    unsafe {
        GetSecurityInfo(
            handle,
            kind,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut list),
            None,
            Some(&mut descriptor.0),
        )
        .ok()?;
    }
    // No list at all means that everyone has access.
    if owner.is_invalid() || list.is_null() || !user.trusts(owner) {
        return Ok(false);
    }
    // SAFETY: the list was checked above and belongs to the live descriptor.
    for index in 0..u32::from(unsafe { (*list).AceCount }) {
        let mut entry: *mut c_void = std::ptr::null_mut();
        // SAFETY: the index is within the list, and a returned entry starts with
        // its header. An allowed entry of type 0 holds its SID at `SidStart`.
        unsafe {
            GetAce(list, index, &mut entry)?;
            match (*entry.cast::<ACE_HEADER>()).AceType {
                ACCESS_DENIED => {}
                ACCESS_ALLOWED => {
                    let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
                    if !user.trusts(PSID((&raw mut (*entry).SidStart).cast())) {
                        return Ok(false);
                    }
                }
                _ => return Ok(false),
            }
        }
    }
    Ok(true)
}

pub(crate) fn information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file is open and the out structure is writable.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut information)? };
    Ok(information)
}

/// The volume and the 128-bit file ID, which ReFS needs in full.
pub(crate) fn identity(file: &File) -> io::Result<(u64, [u8; 16])> {
    let mut id = FILE_ID_INFO::default();
    // SAFETY: the file is open, and the buffer is exactly one FILE_ID_INFO.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )?;
    }
    Ok((id.VolumeSerialNumber, id.FileId.Identifier))
}

/// The same descriptor with further SDDL entries, to try what must be refused.
#[cfg(test)]
pub(crate) fn descriptor_for_test(inherit: &str, more: &str) -> PrivateDescriptor {
    PrivateDescriptor::with_entries(inherit, more).unwrap()
}
