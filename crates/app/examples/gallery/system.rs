use std::ffi::c_void;

pub const NOW: i64 = 1_800_000_000_000;
const CLOCK_REALTIME: u32 = 0;
const NANOS: i64 = 1_000_000_000;
const RESIDENT_MEMORY: u64 = 201_326_592;

unsafe extern "C" {
    fn clock_gettime_nsec_np(clock: u32) -> u64;
}

// The linker resolves the statically linked standard library and libc crate to these definitions.
#[unsafe(no_mangle)]
extern "C" fn clock_gettime(clock: u32, time: *mut [i64; 2]) -> i32 {
    let nanos = match clock {
        CLOCK_REALTIME => NOW * 1_000_000,
        // SAFETY: the call takes no pointers.
        _ => unsafe { clock_gettime_nsec_np(clock) as i64 },
    };
    // SAFETY: the caller passes a timespec, which is two 64-bit integers on macOS.
    unsafe { time.write([nanos / NANOS, nanos % NANOS]) };
    0
}

#[unsafe(no_mangle)]
extern "C" fn proc_pidinfo(_: i32, _: i32, _: u64, info: *mut c_void, size: i32) -> i32 {
    // SAFETY: the caller passes a proc_taskinfo of `size` bytes, which starts with the virtual and resident sizes.
    unsafe {
        info.write_bytes(0, size as usize);
        info.cast::<[u64; 2]>().write([0, RESIDENT_MEMORY]);
    }
    size
}
