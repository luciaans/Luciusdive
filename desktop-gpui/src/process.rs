//! Child processes that never flash a console window.
use std::{
    io::Read,
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const POLL: Duration = Duration::from_millis(15);

pub type SharedChild = Arc<Mutex<Child>>;

/// The only way this crate starts a program.
pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

pub fn kill(child: &Mutex<Child>) {
    let _ = child.lock().unwrap().kill();
}

/// Waits without holding the lock, so another thread can kill the child.
pub fn wait(child: &Mutex<Child>, timeout: Duration) -> Option<i32> {
    let start = Instant::now();
    loop {
        match child.lock().unwrap().try_wait() {
            Ok(Some(status)) => return Some(status.code().unwrap_or(-1)),
            Err(_) => return Some(-1),
            Ok(None) if start.elapsed() >= timeout => return None,
            Ok(None) => {}
        }
        thread::sleep(POLL);
    }
}

/// Drains `reader` on a thread, keeping the first or the last `limit` bytes.
pub fn collect(
    mut reader: impl Read + Send + 'static,
    limit: usize,
    keep_last: bool,
) -> mpsc::Receiver<String> {
    let (done, text) = mpsc::channel();
    thread::spawn(move || {
        let (mut kept, mut chunk) = (Vec::new(), [0; 8192]);
        while let Ok(read @ 1..) = reader.read(&mut chunk) {
            kept.extend_from_slice(&chunk[..read]);
            let excess = kept.len().saturating_sub(limit);
            if keep_last {
                kept.drain(..excess);
            } else {
                kept.truncate(limit);
            }
        }
        let _ = done.send(String::from_utf8_lossy(&kept).into_owned());
    });
    text
}

/// Text from `collect` after its process ended. A grandchild may still hold the pipe, so the
/// wait is bounded.
pub fn collected(text: &mpsc::Receiver<String>) -> String {
    text.recv_timeout(Duration::from_secs(3))
        .unwrap_or_default()
}

/// Runs to the end. Returns the exit code and stdout, or `None` when it did not start or
/// was killed at the timeout.
pub fn run(command: &mut Command, timeout: Duration) -> Option<(i32, String)> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = collect(child.stdout.take()?, 1 << 20, false);
    let child = Mutex::new(child);
    let Some(code) = wait(&child, timeout) else {
        kill(&child);
        return None;
    };
    Some((code, collected(&stdout)))
}

/// Hidden by Windows itself, such as a suspended app or a window on another desktop.
///
/// # Safety
/// `window` must come from a window query. It may have gone stale.
pub unsafe fn cloaked(window: windows_sys::Win32::Foundation::HWND) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    let mut cloaked = 0u32;
    // SAFETY: the pointer and size describe `cloaked`. A stale handle only makes the call fail.
    unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED as _,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
    }
    cloaked != 0
}

/// Hands the foreground back to the window under the widget, so DeskDive acts on that app.
/// Does nothing when the widget is not in front.
pub fn release_foreground() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GW_HWNDNEXT, GWL_EXSTYLE, GetForegroundWindow, GetWindow, GetWindowLongPtrW,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW,
    };
    // SAFETY: plain window queries. A handle that went stale only makes a call fail.
    unsafe {
        let mut window = GetForegroundWindow();
        let mut owner = 0;
        GetWindowThreadProcessId(window, &mut owner);
        if window.is_null() || owner != std::process::id() {
            return;
        }
        loop {
            window = GetWindow(window, GW_HWNDNEXT);
            if window.is_null() {
                return;
            }
            let style = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
            if IsWindowVisible(window) != 0
                && IsIconic(window) == 0
                && !cloaked(window)
                && style & (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) == 0
            {
                SetForegroundWindow(window);
                return;
            }
        }
    }
}
