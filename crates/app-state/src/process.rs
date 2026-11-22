//! Resident memory of the GUI process.

/// Resident memory of the current process, in bytes.
#[cfg(target_os = "macos")]
pub fn resident_memory_bytes() -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
    // proc_pidinfo fills the task info when it returns the requested size.
    let read = unsafe {
        libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDTASKINFO, 0, info.as_mut_ptr().cast(), size)
    };
    (read == size).then(|| unsafe { info.assume_init().pti_resident_size })
}

/// Resident memory of the current process, in bytes.
#[cfg(windows)]
pub fn resident_memory_bytes() -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut info = PROCESS_MEMORY_COUNTERS { cb: size, ..Default::default() };
    // The current-process pseudo handle needs no close.
    let read = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut info, size) };
    (read != 0).then_some(info.WorkingSetSize as u64)
}

/// Resident memory is unavailable on other platforms.
#[cfg(not(any(target_os = "macos", windows)))]
pub fn resident_memory_bytes() -> Option<u64> {
    None
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    #[test]
    fn current_process_has_resident_memory() {
        assert!(super::resident_memory_bytes().is_some_and(|bytes| bytes > 0));
    }
}
