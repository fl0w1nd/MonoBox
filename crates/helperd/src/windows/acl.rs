//! Protected DACLs on helperd's directories under `%ProgramData%`.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION};

/// `%ProgramData%\gpui-box` and what inherits from it (the state): SYSTEM and Administrators only.
pub const DATA: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
/// `Logs`: the same, and every user reads.
pub const LOGS: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)";

/// Replaces `path`'s DACL with the one in `sddl`, not inheriting from the parent. Children that
/// inherit take the new entries.
pub fn protect(path: &Path, sddl: &str) -> io::Result<()> {
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let (sddl, path) = (wide(sddl.as_ref()), wide(path.as_os_str()));
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `sddl` is NUL-terminated; the descriptor is LocalAlloc'd and freed below, after the
    // DACL that points into it has been applied.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let (mut present, mut defaulted) = (0, 0);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let result = if GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) == 0 {
            Err(io::Error::last_os_error())
        } else {
            match SetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null(),
            ) {
                0 => Ok(()),
                error => Err(io::Error::from_raw_os_error(error as i32)),
            }
        };
        LocalFree(descriptor);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_logs_admit_users() {
        for sddl in [DATA, LOGS] {
            assert!(sddl.starts_with("D:P") && !sddl.contains(";WD)") && !sddl.contains(";AU)"));
        }
        assert!(!DATA.contains(";BU)"));
        assert!(LOGS.ends_with("(A;OICI;FRFX;;;BU)"));
    }

    /// Applying a protected DACL needs WRITE_DAC, which the creator of a directory has.
    #[test]
    fn applies_to_a_directory_this_user_created() {
        let dir = tempfile::tempdir().unwrap();
        let me = helper_api::windows::current_sid().unwrap();
        protect(dir.path(), &format!("D:P(A;OICI;FA;;;{me})(A;OICI;FA;;;SY)")).unwrap();
        std::fs::write(dir.path().join("x"), "x").unwrap();
    }
}
