//! A named section in memory, open to this user alone. There is no file: a
//! mapped file cannot be deleted on Windows, so each input would leave one.

use super::{refused, Lease, NativeInputPermitRef, FILE_SIZE, HEADER_SIZE};
use crate::windows_private::{is_private, PrivateDescriptor};
use std::{
    io,
    path::PathBuf,
    ptr::NonNull,
    sync::atomic::{AtomicU32, Ordering},
};
use windows::{
    core::{Owned, HSTRING},
    Win32::{
        Foundation::{
            GetLastError, SetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE,
            INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Security::Authorization::SE_KERNEL_OBJECT,
        Storage::FileSystem::READ_CONTROL,
        System::{
            Memory::{
                CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile,
                FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
            },
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
        },
    },
};

/// Set by the creator when it is done with a permit while it keeps running.
/// Its death is seen through the process itself.
const RELEASED: usize = 544;

/// Windows frees the section with its last handle.
pub(super) type Keep = ();

pub(super) struct Created {
    pub(super) region: Region,
    pub(super) keep: Keep,
    pub(super) path: PathBuf,
    pub(super) device: u64,
    pub(super) inode: u64,
}

pub(super) struct Region {
    pointer: NonNull<u8>,
    _section: Owned<HANDLE>,
    /// The creator's process, held by the owner so its PID cannot be reused.
    creator: Option<Owned<HANDLE>>,
}
// SAFETY: after publication the fixed-size mapping is accessed only through
// aligned lock-free atomic fields, kernel handles may be used from any thread,
// and unmapping happens only after all references to this Region are dropped.
unsafe impl Send for Region {}
// SAFETY: the same atomic-only and lifetime guarantees permit shared reads.
unsafe impl Sync for Region {}

/// The performance counter is one clock for every process on this PC.
pub(super) fn monotonic_ns() -> io::Result<u64> {
    let (mut count, mut frequency) = (0i64, 0i64);
    // SAFETY: both pointers are writable for the duration of the calls.
    unsafe {
        QueryPerformanceCounter(&mut count)?;
        QueryPerformanceFrequency(&mut frequency)?;
    }
    u128::try_from(count)
        .ok()
        .and_then(|count| count.checked_mul(1_000_000_000))
        .and_then(|value| value.checked_div(u128::try_from(frequency).ok()?))
        .and_then(|value| u64::try_from(value).ok())
        .ok_or_else(refused)
}

fn section_name(nonce: &str) -> HSTRING {
    HSTRING::from(format!("Local\\gwt-mobile-input-{nonce}"))
}

pub(super) fn create(nonce: &str, header: &[u8]) -> io::Result<Created> {
    if header.len() > HEADER_SIZE {
        return Err(refused());
    }
    let descriptor = PrivateDescriptor::new("")?;
    // SAFETY: the attributes and the name outlive the call, and `Owned` takes
    // the handle only after the call returned a valid one.
    let section = unsafe {
        SetLastError(ERROR_SUCCESS);
        let section = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            Some(&descriptor.attributes()),
            PAGE_READWRITE,
            0,
            FILE_SIZE as u32,
            &section_name(nonce),
        )?;
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        let section = Owned::new(section);
        if existed {
            return Err(refused());
        }
        section
    };
    let region = Region::new(section, None)?;
    // SAFETY: the new section is 4KiB, zeroed and still unpublished; the header
    // was bounded above and ends before the atomic fields.
    unsafe {
        std::ptr::copy_nonoverlapping(header.as_ptr(), region.pointer.as_ptr(), header.len());
    }
    Ok(Created {
        region,
        keep: (),
        path: PathBuf::new(),
        device: 0,
        inode: 0,
    })
}

pub(super) fn open(reference: &NativeInputPermitRef) -> io::Result<(Region, [u8; HEADER_SIZE])> {
    let nonce = uuid::Uuid::parse_str(&reference.nonce).map_err(|_| refused())?;
    // SAFETY: the name outlives the call; both calls return an owned handle.
    let (section, creator) = unsafe {
        (
            Owned::new(OpenFileMappingW(
                FILE_MAP_READ.0 | FILE_MAP_WRITE.0 | READ_CONTROL.0,
                false,
                &section_name(&nonce.to_string()),
            )?),
            Owned::new(OpenProcess(PROCESS_SYNCHRONIZE, false, reference.host_pid)?),
        )
    };
    if !is_private(*section, SE_KERNEL_OBJECT)? {
        return Err(refused());
    }
    let region = Region::new(section, Some(creator))?;
    let mut bytes = [0; HEADER_SIZE];
    // SAFETY: the view is at least 4KiB, and the creator wrote the header once,
    // before it handed out the reference.
    unsafe {
        std::ptr::copy_nonoverlapping(region.pointer.as_ptr(), bytes.as_mut_ptr(), HEADER_SIZE);
    }
    Ok((region, bytes))
}

impl Region {
    fn new(section: Owned<HANDLE>, creator: Option<Owned<HANDLE>>) -> io::Result<Self> {
        // SAFETY: the handle is a live section. A section smaller than the
        // requested view makes the call fail.
        let view =
            unsafe { MapViewOfFile(*section, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, FILE_SIZE) };
        let pointer = NonNull::new(view.Value.cast::<u8>()).ok_or_else(io::Error::last_os_error)?;
        Ok(Self {
            pointer,
            _section: section,
            creator,
        })
    }

    pub(super) fn pointer(&self) -> NonNull<u8> {
        self.pointer
    }

    fn released(&self) -> &AtomicU32 {
        // SAFETY: the view is page-aligned, the offset is AtomicU32-aligned and
        // outside the header, and this field is only ever accessed atomically.
        unsafe { AtomicU32::from_ptr(self.pointer.as_ptr().add(RELEASED).cast()) }
    }

    pub(super) fn lease(&self) -> Lease {
        if self.released().load(Ordering::Acquire) != 0 {
            return Lease::Released;
        }
        let Some(creator) = &self.creator else {
            return Lease::Held;
        };
        // SAFETY: the handle stays open for as long as this region does.
        match unsafe { WaitForSingleObject(**creator, 0) } {
            WAIT_OBJECT_0 => Lease::Released,
            WAIT_TIMEOUT => Lease::Held,
            _ => Lease::Unknown,
        }
    }

    pub(super) fn release_lease(&self) -> io::Result<()> {
        self.released().store(1, Ordering::Release);
        Ok(())
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: this is the address MapViewOfFile returned, and Rust's
        // borrowing/Arc lifetime guarantees no atomic reference survives.
        let _ = unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.pointer.as_ptr().cast(),
            })
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows_private::descriptor_for_test;

    fn reference(nonce: &str) -> NativeInputPermitRef {
        NativeInputPermitRef {
            path: PathBuf::new(),
            nonce: nonce.to_owned(),
            device: 0,
            inode: 0,
            host_pid: std::process::id(),
            host_birth: 0,
        }
    }

    #[test]
    fn a_section_that_others_can_open_is_refused() {
        for (list, accepted) in [("", true), ("(A;;GR;;;WD)", false)] {
            let nonce = uuid::Uuid::new_v4().to_string();
            let descriptor = descriptor_for_test("", list);
            // SAFETY: the attributes and the name outlive the call.
            let _section = unsafe {
                Owned::new(
                    CreateFileMappingW(
                        INVALID_HANDLE_VALUE,
                        Some(&descriptor.attributes()),
                        PAGE_READWRITE,
                        0,
                        FILE_SIZE as u32,
                        &section_name(&nonce),
                    )
                    .unwrap(),
                )
            };
            assert_eq!(open(&reference(&nonce)).is_ok(), accepted, "{list}");
            // A name that is already taken is never adopted as our own.
            assert!(create(&nonce, &[]).is_err());
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // cmd ships with Windows.
    fn a_creator_that_is_gone_no_longer_holds_its_lease() {
        let nonce = uuid::Uuid::new_v4().to_string();
        let _created = create(&nonce, &[]).unwrap();
        // The child waits for its input to close, then ends by itself.
        let mut child = std::process::Command::new("cmd")
            .args(["/d", "/c", "set /p line="])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut reference = reference(&nonce);
        reference.host_pid = child.id();
        let (owner, _) = open(&reference).unwrap();
        assert!(owner.lease() == Lease::Held);
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(owner.lease() == Lease::Released);
    }
}
