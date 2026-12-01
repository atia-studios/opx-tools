use crate::error::{Error, Result};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
#[cfg(windows)]
#[path = "windows_acl.rs"]
mod acl;

pub fn root() -> Result<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .filter(|p| {
            p.is_absolute() && !p.components().any(|c| c == std::path::Component::ParentDir)
        })
        .ok_or(Error::ACCESS)?;
    let m = fs::symlink_metadata(&home)?;
    if linked(&m) || !m.is_dir() {
        return Err(Error::ACCESS);
    }
    #[cfg(unix)]
    unix_access(&m, false)?;
    Ok(home.join(".opx"))
}
fn linked(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        m.file_type().is_symlink()
    }
}
#[cfg(unix)]
fn unix_access(m: &fs::Metadata, private: bool) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    if m.uid() != rustix::process::geteuid().as_raw()
        || m.mode() & (if private { 0o077 } else { 0o022 }) != 0
    {
        return Err(Error::ACCESS);
    }
    Ok(())
}

pub fn inspect(path: &Path, dir: bool) -> Result<bool> {
    let m = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    if linked(&m) || (dir && !m.is_dir()) || (!dir && !m.is_file()) {
        return Err(Error::ACCESS);
    }
    #[cfg(unix)]
    unix_access(&m, !dir)?;
    #[cfg(windows)]
    acl::check(path)?;
    Ok(true)
}
pub fn directory(path: &Path) -> Result<()> {
    if !inspect(path, true)? {
        #[cfg(unix)]
        let created = {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(path)
        };
        #[cfg(windows)]
        let created = acl::create(path);
        if let Err(e) = created
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        if !inspect(path, true)? {
            return Err(Error::ACCESS);
        }
    }
    Ok(())
}
pub fn create_private_file(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).read(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(windows)]
    acl::own_new(path)?;
    Ok(file)
}

pub fn private_temp(dir: &Path) -> Result<tempfile::NamedTempFile> {
    let tmp = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(windows)]
    acl::own_new(tmp.path())?;
    if !inspect(tmp.path(), false)? {
        return Err(Error::ACCESS);
    }
    Ok(tmp)
}
pub fn config_dir(root: &Path) -> Result<PathBuf> {
    let dir = root.join("config");
    if !inspect(root, true)? || !inspect(&dir, true)? {
        return Err(Error::MISSING);
    }
    Ok(dir)
}
