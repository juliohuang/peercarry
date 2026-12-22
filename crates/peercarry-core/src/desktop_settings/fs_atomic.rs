//! Atomic config persistence and OS-specific file security preservation.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::{ApiError, SettingsContext, Snapshot};

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        #[cfg(windows)]
        // Windows-only: clear the read-only attribute on our own temp file
        // before cleanup; Unix permissions are never widened here.
        #[allow(clippy::permissions_set_readonly_false)]
        if let Ok(metadata) = fs::metadata(&self.0) {
            let mut permissions = metadata.permissions();
            if permissions.readonly() {
                permissions.set_readonly(false);
                let _ = fs::set_permissions(&self.0, permissions);
            }
        }
        let _ = fs::remove_file(&self.0);
    }
}

pub(super) fn atomic_save(
    context: &SettingsContext,
    original: &Snapshot,
    bytes: &[u8],
) -> Result<(), ApiError> {
    let parent = context.path.parent().ok_or_else(ApiError::storage)?;
    fs::create_dir_all(parent).map_err(|_| ApiError::storage())?;
    let temp_path = parent.join(format!(".peercarry-settings-{}.tmp", uuid::Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(windows)]
    if original.exists {
        use std::os::windows::fs::OpenOptionsExt;
        // Keep one stable handle while copying the original owner and DACL.
        options.access_mode(0x4000_0000 | 0x0004_0000 | 0x0008_0000);
    }
    let opened = options.open(&temp_path).map_err(|_| ApiError::storage())?;
    // Only an exclusively created file belongs to this guard.
    let temp = TempFile(temp_path);
    // The handle must close before the guard attempts Windows cleanup.
    let mut file = opened;
    if original.exists {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const ENCRYPTED: u32 = 0x0000_4000;
            let source_attributes = fs::metadata(&context.path)
                .map_err(|_| ApiError::storage())?
                .file_attributes();
            let temp_attributes = file
                .metadata()
                .map_err(|_| ApiError::storage())?
                .file_attributes();
            if source_attributes & ENCRYPTED != temp_attributes & ENCRYPTED {
                return Err(ApiError::storage());
            }
        }
        copy_security(&context.path, &file).map_err(|_| ApiError::storage())?;
    }
    file.write_all(bytes).map_err(|_| ApiError::storage())?;
    file.sync_all().map_err(|_| ApiError::storage())?;
    if original.exists {
        let permissions = fs::metadata(&context.path)
            .map_err(|_| ApiError::storage())?
            .permissions();
        fs::set_permissions(&temp.0, permissions).map_err(|_| ApiError::storage())?;
        file.sync_all().map_err(|_| ApiError::storage())?;
    }
    drop(file);
    let current = context.read()?;
    if current.exists != original.exists || current.bytes != original.bytes {
        return Err(ApiError::conflict());
    }
    fs::rename(&temp.0, &context.path).map_err(|_| ApiError::storage())?;
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn copy_security(original: &Path, replacement: &fs::File) -> io::Result<()> {
    linux_file_security::copy(original, replacement)
}

#[cfg(target_os = "linux")]
mod linux_file_security {
    use std::collections::BTreeMap;
    use std::ffi::{c_char, c_void, CString};
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    extern "C" {
        fn flistxattr(fd: i32, list: *mut c_char, size: usize) -> isize;
        fn fgetxattr(fd: i32, name: *const c_char, value: *mut c_void, size: usize) -> isize;
        fn fsetxattr(
            fd: i32,
            name: *const c_char,
            value: *const c_void,
            size: usize,
            flags: i32,
        ) -> i32;
        fn fremovexattr(fd: i32, name: *const c_char) -> i32;
        fn fchown(fd: i32, owner: u32, group: u32) -> i32;
    }

    fn attributes(file: &File) -> io::Result<BTreeMap<CString, Vec<u8>>> {
        let fd = file.as_raw_fd();
        let length = unsafe { flistxattr(fd, std::ptr::null_mut(), 0) };
        if length < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(95) {
                return Ok(BTreeMap::new());
            } // ENOTSUP
            return Err(error);
        }
        if length > 1024 * 1024 {
            return Err(io::Error::other("extended attributes too large"));
        }
        let mut names = vec![0u8; length as usize];
        if length != 0 {
            let read = unsafe { flistxattr(fd, names.as_mut_ptr().cast(), names.len()) };
            if read < 0 {
                return Err(io::Error::last_os_error());
            }
            names.truncate(read as usize);
        }
        let mut result = BTreeMap::new();
        for name in names
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
        {
            let name =
                CString::new(name).map_err(|_| io::Error::other("invalid attribute name"))?;
            let length = unsafe { fgetxattr(fd, name.as_ptr(), std::ptr::null_mut(), 0) };
            if length < 0 {
                return Err(io::Error::last_os_error());
            }
            if length > 1024 * 1024 {
                return Err(io::Error::other("extended attribute too large"));
            }
            let mut value = vec![0u8; length as usize];
            if length != 0 {
                let read =
                    unsafe { fgetxattr(fd, name.as_ptr(), value.as_mut_ptr().cast(), value.len()) };
                if read < 0 {
                    return Err(io::Error::last_os_error());
                }
                value.truncate(read as usize);
            }
            result.insert(name, value);
        }
        Ok(result)
    }

    pub(super) fn copy(original: &Path, replacement: &File) -> io::Result<()> {
        let source = File::open(original)?;
        let source_meta = source.metadata()?;
        let destination_meta = replacement.metadata()?;
        if (source_meta.uid(), source_meta.gid())
            != (destination_meta.uid(), destination_meta.gid())
            && unsafe {
                fchown(
                    replacement.as_raw_fd(),
                    source_meta.uid(),
                    source_meta.gid(),
                )
            } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let source_attrs = attributes(&source)?;
        let destination_attrs = attributes(replacement)?;
        for name in destination_attrs
            .keys()
            .filter(|name| !source_attrs.contains_key(*name))
        {
            if unsafe { fremovexattr(replacement.as_raw_fd(), name.as_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        for (name, value) in &source_attrs {
            if destination_attrs.get(name) == Some(value) {
                continue;
            }
            if unsafe {
                fsetxattr(
                    replacement.as_raw_fd(),
                    name.as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub(super) fn copy_security(original: &Path, replacement: &fs::File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    extern "C" {
        fn fcopyfile(from: i32, to: i32, state: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    let source = fs::File::open(original)?;
    // COPYFILE_ACL | COPYFILE_STAT | COPYFILE_XATTR; no file data is copied.
    if unsafe {
        fcopyfile(
            source.as_raw_fd(),
            replacement.as_raw_fd(),
            std::ptr::null_mut(),
            7,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let source_metadata = source.metadata()?;
    let copied_metadata = replacement.metadata()?;
    if (
        source_metadata.uid(),
        source_metadata.gid(),
        source_metadata.mode() & 0o7777,
    ) != (
        copied_metadata.uid(),
        copied_metadata.gid(),
        copied_metadata.mode() & 0o7777,
    ) {
        return Err(io::Error::other("file security could not be preserved"));
    }
    Ok(())
}

#[cfg(all(not(windows), not(target_os = "linux"), not(target_os = "macos")))]
pub(super) fn copy_security(_original: &Path, _replacement: &fs::File) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "file security preservation is unsupported",
    ))
}

// std::fs::Permissions on Windows covers only the read-only attribute. Copy
// the DACL and owner/group before any secrets are written to the new file.
#[cfg(windows)]
pub(super) fn copy_security(original: &Path, replacement: &fs::File) -> io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    #[link(name = "advapi32")]
    extern "system" {
        fn GetFileSecurityW(
            name: *const u16,
            requested: u32,
            descriptor: *mut c_void,
            length: u32,
            needed: *mut u32,
        ) -> i32;
        fn GetSecurityDescriptorControl(
            descriptor: *const c_void,
            control: *mut u16,
            revision: *mut u32,
        ) -> i32;
        fn GetSecurityDescriptorOwner(
            descriptor: *const c_void,
            owner: *mut *mut c_void,
            defaulted: *mut i32,
        ) -> i32;
        fn GetSecurityDescriptorGroup(
            descriptor: *const c_void,
            group: *mut *mut c_void,
            defaulted: *mut i32,
        ) -> i32;
        fn GetSecurityDescriptorDacl(
            descriptor: *const c_void,
            present: *mut i32,
            dacl: *mut *mut c_void,
            defaulted: *mut i32,
        ) -> i32;
        fn GetSecurityDescriptorSacl(
            descriptor: *const c_void,
            present: *mut i32,
            sacl: *mut *mut c_void,
            defaulted: *mut i32,
        ) -> i32;
        fn SetSecurityInfo(
            handle: *mut c_void,
            object_type: u32,
            requested: u32,
            owner: *mut c_void,
            group: *mut c_void,
            dacl: *mut c_void,
            sacl: *mut c_void,
        ) -> u32;
    }
    const SECURITY: u32 = 0x1 | 0x2 | 0x4 | 0x10; // owner, group, DACL, integrity label
    const DACL_PROTECTED: u16 = 0x1000;
    const PROTECTED_DACL: u32 = 0x8000_0000;
    const UNPROTECTED_DACL: u32 = 0x2000_0000;
    let source: Vec<u16> = original.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut needed = 0u32;
    unsafe {
        GetFileSecurityW(
            source.as_ptr(),
            SECURITY,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
    }
    if needed == 0 || needed > 1024 * 1024 {
        return Err(io::Error::last_os_error());
    }
    let mut descriptor = vec![0u8; needed as usize];
    if unsafe {
        GetFileSecurityW(
            source.as_ptr(),
            SECURITY,
            descriptor.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut control = 0u16;
    let mut revision = 0u32;
    if unsafe {
        GetSecurityDescriptorControl(descriptor.as_ptr().cast(), &mut control, &mut revision)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let protection = if control & DACL_PROTECTED != 0 {
        PROTECTED_DACL
    } else {
        UNPROTECTED_DACL
    };
    let mut owner = std::ptr::null_mut();
    let mut group = std::ptr::null_mut();
    let mut dacl = std::ptr::null_mut();
    let mut sacl = std::ptr::null_mut();
    let mut present = 0;
    let mut defaulted = 0;
    // The owner, group and DACL pointers borrow from `descriptor`, which stays
    // alive until after SetSecurityInfo has consumed them.
    let descriptor_ptr = descriptor.as_ptr().cast();
    if unsafe { GetSecurityDescriptorOwner(descriptor_ptr, &mut owner, &mut defaulted) } == 0
        || unsafe { GetSecurityDescriptorGroup(descriptor_ptr, &mut group, &mut defaulted) } == 0
        || unsafe {
            GetSecurityDescriptorDacl(descriptor_ptr, &mut present, &mut dacl, &mut defaulted)
        } == 0
        || unsafe {
            GetSecurityDescriptorSacl(descriptor_ptr, &mut present, &mut sacl, &mut defaulted)
        } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let error = unsafe {
        SetSecurityInfo(
            replacement.as_raw_handle().cast(),
            1,
            SECURITY | protection,
            owner,
            group,
            dacl,
            sacl,
        )
    };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    Ok(())
}
