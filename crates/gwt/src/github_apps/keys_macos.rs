//! Secrets in the macOS Keychain.

use std::ptr::{self, NonNull};

use objc2_core_foundation::{kCFBooleanTrue, CFData, CFDictionary, CFRetained, CFString, CFType};
use objc2_security::{
    errSecDuplicateItem, errSecItemNotFound, errSecSuccess, kSecAttrAccount, kSecAttrService,
    kSecClass, kSecClassGenericPassword, kSecReturnData, kSecValueData, SecItemAdd,
    SecItemCopyMatching, SecItemDelete, SecItemUpdate,
};

fn failed(action: &str, status: i32) -> String {
    format!("macOS Keychain could not {action} the key (status {status}).")
}

pub fn put(service: &str, name: &str, secret: &str) -> Result<(), String> {
    let account = CFString::from_str(name);
    let service = CFString::from_str(service);
    let secret = CFData::from_bytes(secret.as_bytes());
    // SAFETY: Both dictionaries contain only initialized Core Foundation objects.
    let status = unsafe {
        let values = CFDictionary::<CFString, CFType>::from_slices(
            &[kSecClass, kSecAttrService, kSecAttrAccount, kSecValueData],
            &[kSecClassGenericPassword, &service, &account, &secret],
        );
        let status = SecItemAdd(values.as_opaque(), ptr::null_mut());
        if status == errSecDuplicateItem {
            let query = CFDictionary::<CFString, CFType>::from_slices(
                &[kSecClass, kSecAttrService, kSecAttrAccount],
                &[kSecClassGenericPassword, &service, &account],
            );
            let update =
                CFDictionary::<CFString, CFType>::from_slices(&[kSecValueData], &[&secret]);
            SecItemUpdate(query.as_opaque(), update.as_opaque())
        } else {
            status
        }
    };
    if status == errSecSuccess {
        Ok(())
    } else {
        Err(failed("save", status))
    }
}

pub fn get(service: &str, name: &str) -> Result<Option<String>, String> {
    let account = CFString::from_str(name);
    let service = CFString::from_str(service);
    let mut result = ptr::null();
    // SAFETY: The query contains valid, retained Core Foundation objects.
    let status = unsafe {
        let yes = kCFBooleanTrue.ok_or("macOS Keychain is not available.")?;
        let query = CFDictionary::<CFString, CFType>::from_slices(
            &[kSecClass, kSecAttrService, kSecAttrAccount, kSecReturnData],
            &[kSecClassGenericPassword, &service, &account, yes],
        );
        SecItemCopyMatching(query.as_opaque(), &mut result)
    };
    if status == errSecItemNotFound {
        return Ok(None);
    }
    if status != errSecSuccess {
        return Err(failed("read", status));
    }
    let unreadable = || "macOS Keychain returned no readable key.".to_string();
    // SAFETY: A successful CopyMatching returns an owned CF reference.
    let data =
        unsafe { CFRetained::from_raw(NonNull::new(result.cast_mut()).ok_or_else(unreadable)?) }
            .downcast::<CFData>()
            .map_err(|_| unreadable())?;
    String::from_utf8(data.to_vec())
        .map(Some)
        .map_err(|_| unreadable())
}

pub fn delete(service: &str, name: &str) -> Result<(), String> {
    let account = CFString::from_str(name);
    let service = CFString::from_str(service);
    // SAFETY: The query is limited to one of gwt's own services and one account.
    let status = unsafe {
        let query = CFDictionary::<CFString, CFType>::from_slices(
            &[kSecClass, kSecAttrService, kSecAttrAccount],
            &[kSecClassGenericPassword, &service, &account],
        );
        SecItemDelete(query.as_opaque())
    };
    if status == errSecSuccess || status == errSecItemNotFound {
        Ok(())
    } else {
        Err(failed("delete", status))
    }
}
