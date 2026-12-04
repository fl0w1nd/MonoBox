use std::process::ExitCode;

#[cfg(target_os = "macos")]
#[path = "main_unix.rs"]
mod main_unix;
#[cfg(windows)]
#[path = "main_windows.rs"]
mod main_windows;

fn main() -> ExitCode {
    #[cfg(target_os = "macos")]
    return main_unix::main();
    #[cfg(windows)]
    return main_windows::main();
}
