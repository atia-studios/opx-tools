use crate::error::{Error, Result};
use std::{
    ffi::{OsStr, c_void},
    io,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree},
    Security::{Authorization::*, *},
    Storage::FileSystem::CreateDirectoryW,
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};
fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}
fn user() -> io::Result<Vec<usize>> {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut bytes = 0;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut bytes);
        let mut buf = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), bytes, &mut bytes);
        let err = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 { Err(err) } else { Ok(buf) }
    }
}
// TOKEN_USER points into the same aligned buffer, which remains live during comparisons.
fn sid(buf: &[usize]) -> PSID {
    unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid }
}
pub(super) fn check(path: &Path) -> Result<()> {
    unsafe {
        let mut owner = null_mut();
        let mut acl = null_mut();
        let mut sd = null_mut();
        let rc = GetNamedSecurityInfoW(
            wide(path.as_os_str()).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        );
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32).into());
        }
        let _sd = Local(sd);
        let u = user()?;
        if owner.is_null() || acl.is_null() || EqualSid(owner, sid(&u)) == 0 {
            return Err(Error::ACCESS);
        }
        for i in 0..(*acl).AceCount {
            let mut ace = null_mut();
            if GetAce(acl, i.into(), &mut ace) == 0 {
                return Err(Error::ACCESS);
            }
            match (*(ace as *const ACE_HEADER)).AceType {
                1 => continue,
                0 => {}
                _ => return Err(Error::ACCESS),
            }
            let trustee =
                std::ptr::addr_of_mut!((*(ace as *mut ACCESS_ALLOWED_ACE)).SidStart).cast();
            if EqualSid(trustee, sid(&u)) == 0
                && IsWellKnownSid(trustee, WinLocalSystemSid) == 0
                && IsWellKnownSid(trustee, WinBuiltinAdministratorsSid) == 0
            {
                return Err(Error::ACCESS);
            }
        }
        Ok(())
    }
}
// An elevated token can default new objects' owner to Administrators. Set the
// owner only on our freshly created staging file, never on an existing config.
pub(super) fn own_new(path: &Path) -> io::Result<()> {
    let u = user()?;
    let rc = unsafe {
        SetNamedSecurityInfoW(
            wide(path.as_os_str()).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            sid(&u),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc as i32))
    }
}
pub(super) fn create(path: &Path) -> io::Result<()> {
    unsafe {
        let u = user()?;
        let mut raw = null_mut();
        if ConvertSidToStringSidW(sid(&u), &mut raw) == 0 {
            return Err(io::Error::last_os_error());
        }
        let _raw = Local(raw.cast());
        let mut n = 0;
        while *raw.add(n) != 0 {
            n += 1
        }
        let id = String::from_utf16_lossy(std::slice::from_raw_parts(raw, n));
        let desc = format!("O:{id}D:P(A;OICI;FA;;;{id})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
        let mut sd = null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(OsStr::new(&desc)).as_ptr(),
            1,
            &mut sd,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let _sd = Local(sd);
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        if CreateDirectoryW(wide(path.as_os_str()).as_ptr(), &sa) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
