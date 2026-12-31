//! A private file mapped by both processes. The creator's file lock is the
//! lease: the kernel drops it with the descriptor, even for a zombie.

use super::{refused, Lease, NativeInputPermitRef, FILE_SIZE, HEADER_SIZE};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    ptr::NonNull,
};

/// Removes the file once the creator is done.
pub(super) type Keep = tempfile::TempDir;

pub(super) struct Created {
    pub(super) region: Region,
    pub(super) keep: Keep,
    pub(super) path: PathBuf,
    pub(super) device: u64,
    pub(super) inode: u64,
}

pub(super) struct Region {
    pointer: NonNull<u8>,
    file: File,
}
// SAFETY: after publication the fixed-size mapping is accessed only through
// aligned lock-free atomic fields. Its owner never truncates the file, and
// unmapping happens only after all references to this Region are dropped.
unsafe impl Send for Region {}
// SAFETY: the same atomic-only and lifetime guarantees permit shared reads.
unsafe impl Sync for Region {}

pub(super) fn monotonic_ns() -> io::Result<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is writable for the syscall and CLOCK_MONOTONIC is a
    // system-wide clock shared by the Host and owner on this machine.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } != 0 {
        return Err(io::Error::last_os_error());
    }
    u64::try_from(time.tv_sec)
        .ok()
        .and_then(|seconds| seconds.checked_mul(1_000_000_000))
        .and_then(|value| value.checked_add(u64::try_from(time.tv_nsec).ok()?))
        .ok_or_else(refused)
}

fn private_parent(path: &Path) -> io::Result<()> {
    let parent = std::fs::symlink_metadata(path.parent().ok_or_else(refused)?)?;
    // SAFETY: geteuid has no pointer arguments or additional preconditions.
    if !parent.is_dir()
        || parent.mode() & 0o777 != 0o700
        || parent.uid() != unsafe { libc::geteuid() }
    {
        return Err(refused());
    }
    Ok(())
}

pub(super) fn create(_nonce: &str, header: &[u8]) -> io::Result<Created> {
    let keep = tempfile::Builder::new()
        .prefix(".gwt-mobile-input-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let path = keep.path().join("permit");
    private_parent(&path)?;
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    // This descriptor is held for the creator's lifetime. Kernel
    // close releases its lease even when a dead Host remains a zombie.
    // PC revoke itself never acquires or waits for this file lock.
    fs2::FileExt::lock_exclusive(&file)?;
    file.set_len(FILE_SIZE as u64)?;
    file.write_all(header)?;
    let metadata = file.metadata()?;
    Ok(Created {
        region: Region::new(file)?,
        keep,
        path,
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

pub(super) fn open(reference: &NativeInputPermitRef) -> io::Result<(Region, [u8; HEADER_SIZE])> {
    private_parent(&reference.path)?;
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&reference.path)?;
    let metadata = file.metadata()?;
    // SAFETY: geteuid has no pointer arguments or additional preconditions.
    if !metadata.is_file()
        || metadata.len() != FILE_SIZE as u64
        || metadata.mode() & 0o777 != 0o600
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.dev() != reference.device
        || metadata.ino() != reference.inode
        || metadata.nlink() != 1
    {
        return Err(refused());
    }
    let mut bytes = [0; HEADER_SIZE];
    file.read_exact(&mut bytes)?;
    Ok((Region::new(file)?, bytes))
}

impl Region {
    fn new(file: File) -> io::Result<Self> {
        // SAFETY: the file was checked/created as a private regular 4KiB
        // file. Keeping its descriptor and mapping alive prevents unlink
        // from invalidating memory. No supported operation truncates it.
        let pointer = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                FILE_SIZE,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if pointer == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let pointer = NonNull::new(pointer.cast()).ok_or_else(refused)?;
        Ok(Self { pointer, file })
    }

    pub(super) fn pointer(&self) -> NonNull<u8> {
        self.pointer
    }

    /// The owner's independent open uses a nonblocking query and keeps no lock.
    pub(super) fn lease(&self) -> Lease {
        match fs2::FileExt::try_lock_shared(&self.file) {
            Ok(()) if fs2::FileExt::unlock(&self.file).is_ok() => Lease::Released,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Lease::Held,
            _ => Lease::Unknown,
        }
    }

    #[cfg(test)]
    pub(super) fn release_lease(&self) -> io::Result<()> {
        fs2::FileExt::unlock(&self.file)
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: this is the original mmap address/length, and Rust's
        // borrowing/Arc lifetime guarantees no atomic reference survives.
        let _ = unsafe { libc::munmap(self.pointer.as_ptr().cast(), FILE_SIZE) };
    }
}
