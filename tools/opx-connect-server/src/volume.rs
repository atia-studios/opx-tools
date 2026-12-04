use std::{
    fs::{self, File, OpenOptions},
    io,
    os::fd::{AsRawFd, FromRawFd},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, Debug)]
pub struct VolumeIdentity {
    pub device: u64,
    pub inode: u64,
    pub managed_device: u64,
    pub managed_inode: u64,
}

pub struct VolumeHandle {
    _root: File,
    pub data: File,
    pub available_bytes: u64,
}

pub fn validate_path(path: &Path) -> io::Result<PathBuf> {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "volume path must be absolute and contain no '..'",
        ));
    }
    let canonical = path.canonicalize()?;
    if canonical != path {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "volume path must be canonical and cannot include symlink components",
        ));
    }
    let metadata = fs::symlink_metadata(&canonical)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "volume path must be an existing directory",
        ));
    }
    Ok(canonical)
}

fn open_directory(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

fn openat_directory(parent: &File, name: &std::ffi::CStr) -> io::Result<File> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn data_dir(root: &File, create: bool) -> io::Result<File> {
    let name = c".opx-connect-managed";
    if create {
        let result = unsafe { libc::mkdirat(root.as_raw_fd(), name.as_ptr(), 0o700) };
        if result != 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
        }
    }
    let dir = openat_directory(root, name)?;
    let metadata = dir.metadata()?;
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "managed volume directory must be owned by the service account and private",
        ));
    }
    Ok(dir)
}

pub fn register(path: &Path) -> io::Result<(PathBuf, VolumeIdentity)> {
    let path = validate_path(path)?;
    let root = open_directory(&path)?;
    let data = data_dir(&root, true)?;
    let root_meta = root.metadata()?;
    let data_meta = data.metadata()?;
    if root_meta.dev() != data_meta.dev() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "managed directory is not on the registered volume",
        ));
    }
    let identity = VolumeIdentity {
        device: root_meta.dev(),
        inode: root_meta.ino(),
        managed_device: data_meta.dev(),
        managed_inode: data_meta.ino(),
    };
    Ok((path, identity))
}

pub fn open_registered(path: &Path, identity: VolumeIdentity) -> io::Result<VolumeHandle> {
    let root = open_directory(path)?;
    let root_meta = root.metadata()?;
    if root_meta.dev() != identity.device || root_meta.ino() != identity.inode {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "registered volume mount identity changed",
        ));
    }
    let data = data_dir(&root, false)?;
    let data_meta = data.metadata()?;
    if data_meta.dev() != identity.managed_device || data_meta.ino() != identity.managed_inode {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "registered managed directory identity changed",
        ));
    }
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::fstatvfs(root.as_raw_fd(), &mut stats) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    let available_bytes =
        (stats.f_bavail as u128 * stats.f_frsize as u128).min(u64::MAX as u128) as u64;
    Ok(VolumeHandle {
        _root: root,
        data,
        available_bytes,
    })
}

impl VolumeHandle {
    pub fn create_stage(&self, key: &str) -> io::Result<File> {
        validate_key(key)?;
        let name = std::ffi::CString::new(key)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid physical key"))?;
        let fd = unsafe {
            libc::openat(
                self.data.as_raw_fd(),
                name.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub fn open_object(&self, key: &str) -> io::Result<File> {
        validate_key(key)?;
        let name = std::ffi::CString::new(key)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid physical key"))?;
        let fd = unsafe {
            libc::openat(
                self.data.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "managed object is not a regular file",
            ));
        }
        Ok(file)
    }

    pub fn finalize(&self, stage: &str, object: &str) -> io::Result<()> {
        validate_key(stage)?;
        validate_key(object)?;
        let from = std::ffi::CString::new(stage)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid physical key"))?;
        let to = std::ffi::CString::new(object)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid physical key"))?;
        let result = unsafe {
            libc::linkat(
                self.data.as_raw_fd(),
                from.as_ptr(),
                self.data.as_raw_fd(),
                to.as_ptr(),
                0,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        self.unlink(stage)?;
        self.data.sync_all()?;
        Ok(())
    }

    pub fn unlink(&self, key: &str) -> io::Result<()> {
        validate_key(key)?;
        let name = std::ffi::CString::new(key)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid physical key"))?;
        let result = unsafe { libc::unlinkat(self.data.as_raw_fd(), name.as_ptr(), 0) };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

fn validate_key(key: &str) -> io::Result<()> {
    if key.is_empty()
        || key.len() > 128
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.')
        || key == "."
        || key == ".."
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "physical key is invalid",
        ));
    }
    Ok(())
}
