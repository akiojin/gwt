//! App keys in the Windows Credential Manager.

use windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
            CRED_TYPE_GENERIC,
        },
    },
};

use super::SERVICE;

fn target(name: &str) -> Vec<u16> {
    format!("{SERVICE}/{name}")
        .encode_utf16()
        .chain([0])
        .collect()
}

fn not_found(error: &windows::core::Error) -> bool {
    error.code() == ERROR_NOT_FOUND.to_hresult()
}

fn failed(action: &str, error: &windows::core::Error) -> String {
    format!(
        "Windows Credential Manager could not {action} the App's key ({:#010x}).",
        error.code().0
    )
}

pub fn put(name: &str, secret: &str) -> Result<(), String> {
    let mut target = target(name);
    let mut blob = secret.as_bytes().to_vec();
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    // SAFETY: Every pointer in `credential` outlives the call.
    unsafe { CredWriteW(&credential, 0) }.map_err(|error| failed("save", &error))
}

pub fn get(name: &str) -> Result<Option<String>, String> {
    let target = target(name);
    let mut found: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `target` ends with NUL and `found` is a valid out pointer.
    match unsafe {
        CredReadW(
            PCWSTR(target.as_ptr()),
            CRED_TYPE_GENERIC,
            None,
            &mut found,
        )
    } {
        Ok(()) => {}
        Err(error) if not_found(&error) => return Ok(None),
        Err(error) => return Err(failed("read", &error)),
    }
    // SAFETY: A successful read returns one credential that CredFree releases,
    // and its blob has the stated length.
    let bytes = unsafe {
        let credential = &*found;
        let bytes = if credential.CredentialBlob.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(
                credential.CredentialBlob,
                credential.CredentialBlobSize as usize,
            )
            .to_vec()
        };
        CredFree(found.cast());
        bytes
    };
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "Windows Credential Manager returned no readable key.".to_string())
}

pub fn delete(name: &str) -> Result<(), String> {
    let target = target(name);
    // SAFETY: `target` ends with NUL.
    match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) } {
        Ok(()) => Ok(()),
        Err(error) if not_found(&error) => Ok(()),
        Err(error) => Err(failed("delete", &error)),
    }
}
