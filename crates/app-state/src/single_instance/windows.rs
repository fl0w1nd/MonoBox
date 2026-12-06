use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::{io, ptr, sync::mpsc, thread, time::Duration};

use super::{Gate, claim};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
    },
    System::{DataExchange::COPYDATASTRUCT, LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::WindowsAndMessaging::*,
};

const ID: &str = "dev.monobox.gui";
/// Marks a `WM_COPYDATA` reopen request: NUL-terminated UTF-16 paths, none for a plain reopen.
const REOPEN: usize = 0x6d6e_6278;
// Must match GuiQuit in installer.iss.
const QUIT: usize = 0x6d6e_6271;

struct Mutex(HANDLE);

impl Drop for Mutex {
    fn drop(&mut self) {
        // SAFETY: this is the handle returned by CreateMutexW and it is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

pub struct Instance {
    window: usize,
    listener: Option<thread::JoinHandle<()>>,
    _mutex: Mutex,
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: the listener owns this window and destroys it on its own thread.
        unsafe { PostMessageW(self.window as HWND, WM_CLOSE, 0, 0) };
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Reopen(Vec<PathBuf>),
    Quit,
}

/// Returns `None` when an instance already runs and this process must exit. `handoff` is what to
/// ask of it: the paths to send, none for showing its window; `None` leaves it as it is.
pub fn acquire(handoff: Option<&[PathBuf]>) -> io::Result<Option<(Instance, UnboundedReceiver<Request>)>> {
    let custom = std::env::var("MONOBOX_INSTANCE_ID").ok().filter(|id| !id.is_empty());
    acquire_named(custom.as_deref().unwrap_or(ID), handoff)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

struct WindowsGate<'a> {
    id: &'a str,
    handoff: Option<&'a [PathBuf]>,
}

impl Gate for WindowsGate<'_> {
    type Lease = Mutex;
    fn try_claim(&self) -> io::Result<Option<Mutex>> {
        let name = wide(&format!("Local\\{}", self.id));
        // SAFETY: name is NUL-terminated. No initial ownership is requested; handle lifetime is the claim.
        let (handle, error) = unsafe {
            let handle = CreateMutexW(ptr::null(), 0, name.as_ptr());
            (handle, GetLastError())
        };
        if handle.is_null() {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        let mutex = Mutex(handle);
        Ok((error != ERROR_ALREADY_EXISTS).then_some(mutex))
    }
    fn reopen(&self) -> io::Result<()> {
        self.handoff.map_or(Ok(()), |paths| notify(self.id, paths))
    }
}

fn acquire_named(id: &str, handoff: Option<&[PathBuf]>) -> io::Result<Option<(Instance, UnboundedReceiver<Request>)>> {
    let Some(mutex) = claim(&WindowsGate { id, handoff })? else {
        return Ok(None);
    };

    let (requests, receiver) = unbounded_channel();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let id = id.to_owned();
    let listener = thread::Builder::new()
        .name("instance-listener".into())
        .spawn(move || {
            listen(&id, requests, ready_tx);
        })?;
    match ready_rx.recv().map_err(io::Error::other)? {
        Ok(window) => Ok(Some((
            Instance {
                window,
                listener: Some(listener),
                _mutex: mutex,
            },
            receiver,
        ))),
        Err(error) => {
            let _ = listener.join();
            Err(error)
        }
    }
}

fn encode(paths: &[PathBuf]) -> Vec<u16> {
    paths.iter().flat_map(|p| p.as_os_str().encode_wide().chain([0])).collect()
}

fn decode(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|b| u16::from_ne_bytes(*b)).collect();
    Some(units.split(|c| *c == 0).filter(|p| !p.is_empty()).map(|p| PathBuf::from(OsString::from_wide(p))).collect())
}

fn notify(id: &str, paths: &[PathBuf]) -> io::Result<()> {
    let name = wide(id);
    let mut payload = encode(paths);
    let data = COPYDATASTRUCT {
        dwData: REOPEN,
        cbData: (payload.len() * 2) as u32,
        lpData: if payload.is_empty() { ptr::null_mut() } else { payload.as_mut_ptr().cast() },
    };
    // The first process publishes the mutex before it creates the notification window.
    for _ in 0..40 {
        // SAFETY: both strings are NUL-terminated; FindWindowW returns a borrowed window handle.
        let window = unsafe { FindWindowW(name.as_ptr(), name.as_ptr()) };
        if !window.is_null() {
            // SAFETY: the handle belongs to the primary process. The system copies `data` and the
            // payload it points to, both alive for the call, into the receiving process.
            unsafe {
                let mut pid = 0;
                GetWindowThreadProcessId(window, &mut pid);
                if pid != 0 {
                    AllowSetForegroundWindow(pid);
                }
                let mut accepted = 0;
                if SendMessageTimeoutW(
                    window,
                    WM_COPYDATA,
                    0,
                    &data as *const COPYDATASTRUCT as LPARAM,
                    SMTO_ABORTIFHUNG,
                    10_000,
                    &mut accepted,
                ) == 0
                {
                    return Err(io::Error::last_os_error());
                }
                return if accepted == 1 {
                    Ok(())
                } else {
                    Err(io::Error::other("the running instance did not accept the request"))
                };
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "the running instance did not respond",
    ))
}

fn listen(id: &str, requests: UnboundedSender<Request>, ready: mpsc::SyncSender<io::Result<usize>>) {
    let name = wide(id);
    // SAFETY: the class and window are created and destroyed on this thread. The sender stays
    // on this stack until after the window is destroyed and no callback can access it.
    unsafe {
        let module = GetModuleHandleW(ptr::null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            lpszClassName: name.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            let _ = ready.send(Err(io::Error::last_os_error()));
            return;
        }
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            name.as_ptr(),
            name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            module,
            &requests as *const _ as _,
        );
        if window.is_null() {
            let error = io::Error::last_os_error();
            UnregisterClassW(name.as_ptr(), module);
            let _ = ready.send(Err(error));
            return;
        }
        if ready.send(Ok(window as usize)).is_ok() {
            let mut message = MSG::default();
            while GetMessageW(&mut message, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if IsWindow(window) != 0 {
            DestroyWindow(window);
        }
        UnregisterClassW(name.as_ptr(), module);
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: WM_NCCREATE supplies a valid CREATESTRUCTW. Its sender pointer outlives the window.
    // All other messages either use that pointer while the window lives or go to DefWindowProcW.
    unsafe {
        match message {
            WM_NCCREATE => {
                let create = &*(lparam as *const CREATESTRUCTW);
                SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
            }
            WM_COPYDATA => {
                // The system keeps `cbData` bytes at `lpData` valid while the message is handled, at no
                // promised alignment.
                let data = &*(lparam as *const COPYDATASTRUCT);
                let request = match data.dwData {
                    REOPEN => {
                        let bytes: &[u8] = match (data.lpData.is_null(), data.cbData) {
                            (true, 0) => &[],
                            (true, _) => return 0,
                            (false, len) => std::slice::from_raw_parts(data.lpData as *const u8, len as usize),
                        };
                        let Some(paths) = decode(bytes) else { return 0 };
                        Request::Reopen(paths)
                    }
                    QUIT if data.cbData == 0 => Request::Quit,
                    _ => return 0,
                };
                let sender = GetWindowLongPtrW(window, GWLP_USERDATA) as *const UnboundedSender<Request>;
                return sender
                    .as_ref()
                    .is_some_and(|sender| sender.send(request).is_ok())
                    as LRESULT;
            }
            WM_CLOSE => {
                DestroyWindow(window);
                return 0;
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(test: &str) -> String {
        format!("{ID}.test.{}.{test}", std::process::id())
    }

    #[test]
    fn secondary_reopens_without_claiming_and_exit_releases_the_claim() {
        let id = name("lifetime");
        let (primary, mut requests) = acquire_named(&id, Some(&[][..])).unwrap().unwrap();
        assert!(acquire_named(&id, Some(&[][..])).unwrap().is_none());
        assert_eq!(requests.try_recv(), Ok(Request::Reopen(vec![])));
        let paths = [PathBuf::from(r"C:\a b\c.txt"), PathBuf::from(r"D:\文件.bin")];
        assert!(acquire_named(&id, Some(&paths)).unwrap().is_none());
        assert_eq!(requests.try_recv(), Ok(Request::Reopen(paths.to_vec())));
        assert!(acquire_named(&id, None).unwrap().is_none());
        assert!(requests.try_recv().is_err(), "no handoff asks nothing of the primary");
        drop(primary);
        assert!(acquire_named(&id, Some(&[][..])).unwrap().is_some());
    }

    fn send_copy_data(instance: &Instance, kind: usize, payload: &mut [u8]) -> usize {
        let data = COPYDATASTRUCT {
            dwData: kind,
            cbData: payload.len() as u32,
            lpData: if payload.is_empty() { ptr::null_mut() } else { payload.as_mut_ptr().cast() },
        };
        let mut reply = 0;
        // SAFETY: the instance owns the listener window, and the record and payload outlive the send.
        let sent = unsafe {
            SendMessageTimeoutW(
                instance.window as HWND,
                WM_COPYDATA,
                0,
                &data as *const COPYDATASTRUCT as LPARAM,
                SMTO_ABORTIFHUNG,
                3_000,
                &mut reply,
            )
        };
        assert_ne!(sent, 0, "{}", io::Error::last_os_error());
        reply
    }

    #[test]
    fn accepts_and_queues_quit_without_data() {
        let (instance, mut requests) = acquire_named(&name("quit"), None).unwrap().unwrap();
        assert_eq!(send_copy_data(&instance, QUIT, &mut []), 1);
        assert_eq!(requests.try_recv(), Ok(Request::Quit));
    }

    #[test]
    fn rejects_quit_with_data_and_unknown_requests() {
        let (instance, mut requests) = acquire_named(&name("reject"), None).unwrap().unwrap();
        assert_eq!(send_copy_data(&instance, QUIT, &mut [b'x', 0, 0, 0]), 0);
        assert_eq!(send_copy_data(&instance, 0, &mut []), 0);
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn decodes_a_payload_at_any_alignment() {
        let paths = [PathBuf::from(r"C:\a b\c.txt"), PathBuf::from(r"D:\文件\😀.bin")];
        let bytes: Vec<u8> = encode(&paths).iter().flat_map(|u| u.to_ne_bytes()).collect();
        let mut shifted = vec![0xff];
        shifted.extend_from_slice(&bytes);
        assert_eq!(decode(&shifted[1..]), Some(paths.to_vec()));
        assert_eq!(decode(&bytes), Some(paths.to_vec()));
        assert_eq!(decode(&[]), Some(vec![]));
        assert_eq!(decode(&bytes[..bytes.len() - 1]), None);
    }

    #[test]
    fn another_process_notifies_the_primary() {
        let id = name("process");
        let (_primary, mut requests) = acquire_named(&id, Some(&[][..])).unwrap().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "single_instance::windows::tests::secondary_process",
                "--nocapture",
            ])
            .env("MONOBOX_INSTANCE_TEST", &id)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(requests.try_recv(), Ok(Request::Reopen(vec![PathBuf::from(r"C:\sent.txt")])));
    }

    #[test]
    fn termination_releases_the_claim() {
        let id = name("termination");
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "single_instance::windows::tests::primary_process",
                "--nocapture",
            ])
            .env("MONOBOX_INSTANCE_TEST", &id)
            .env("MONOBOX_INSTANCE_READY", &ready)
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !ready.exists() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let started = ready.exists();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(started, "primary child did not become ready");
        assert!(acquire_named(&id, Some(&[][..])).unwrap().is_some());
    }

    #[test]
    fn primary_process() {
        if let (Ok(id), Some(ready)) = (
            std::env::var("MONOBOX_INSTANCE_TEST"),
            std::env::var_os("MONOBOX_INSTANCE_READY"),
        ) {
            let (_primary, _requests) = acquire_named(&id, Some(&[][..])).unwrap().unwrap();
            std::fs::write(ready, "ready").unwrap();
            thread::sleep(Duration::from_secs(30));
        }
    }

    #[test]
    fn secondary_process() {
        if let Ok(id) = std::env::var("MONOBOX_INSTANCE_TEST") {
            assert!(acquire_named(&id, Some(&[PathBuf::from(r"C:\sent.txt")])).unwrap().is_none());
        }
    }
}
