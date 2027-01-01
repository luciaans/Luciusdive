//! Installed apps from the Start menu and their open windows, matched without guessing.
use crate::process;
use serde_json::Value;
use std::{path::Path, time::Duration};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM},
    System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
    UI::Shell::{ASSOCF_IS_PROTOCOL, ASSOCSTR_EXECUTABLE, AssocQueryStringW},
    UI::WindowsAndMessaging::{
        EnumChildWindows, EnumWindows, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW,
        GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, WS_EX_TOOLWINDOW,
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartApp {
    pub name: String,
    /// The AppUserModelID. `launch_app` accepts it as an exact target.
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppWindow {
    /// As `close_app` expects it, for example `0x1a2b`.
    pub id: String,
    pub title: String,
    /// File name of the executable, empty when unknown.
    pub exe: String,
}

/// Speech splits names differently ("fig craft"), so spaces do not count.
fn key(name: &str) -> String {
    name.to_lowercase().split_whitespace().collect()
}

/// "Google Chrome" is also "chrome" and "Blender 5.2" is also "blender".
fn short_key(name: &str) -> String {
    let lower = name.to_lowercase();
    let mut words: Vec<_> = lower.split_whitespace().collect();
    if words.len() > 1 && matches!(words[0], "google" | "microsoft" | "adobe" | "mozilla") {
        words.remove(0);
    }
    let version = |word: &str| {
        let digits = word.strip_prefix('v').unwrap_or(word);
        digits.starts_with(|c: char| c.is_ascii_digit())
            && digits.chars().all(|c| c.is_ascii_digit() || c == '.')
    };
    if words.len() > 1 && version(words[words.len() - 1]) {
        words.pop();
    }
    words.concat()
}

/// The one app with that name. Several candidates or none give `None`.
pub fn resolve<'a>(name: &str, apps: &'a [StartApp]) -> Option<&'a StartApp> {
    let wanted = key(name);
    for by in [key, short_key] {
        let mut found = apps.iter().filter(|app| by(&app.name) == wanted);
        if let Some(first) = found.next() {
            return found.all(|app| app.id == first.id).then_some(first);
        }
    }
    None
}

/// `resolve`, and else the one app whose name has the same consonants, because the recognizer spells
/// "Herdr" as "herder". Only for going to an app: a guess must never close one.
pub fn resolve_heard<'a>(name: &str, apps: &'a [StartApp]) -> Option<&'a StartApp> {
    fn sound(name: &str) -> String {
        let key = key(name);
        let rest = key.chars().skip(1).filter(|c| !"aeiou".contains(*c));
        key.chars().take(1).chain(rest).collect()
    }
    if let Some(app) = resolve(name, apps) {
        return Some(app);
    }
    let wanted = sound(name);
    if wanted.chars().count() < 3 {
        return None;
    }
    let mut found = apps.iter().filter(|app| sound(&app.name) == wanted);
    let first = found.next()?;
    found.all(|app| app.id == first.id).then_some(first)
}

/// The program Windows opens https links with. `AssocQueryStringW` follows the current choice,
/// which the older `UserChoice` registry key can miss.
pub fn default_browser_exe() -> Option<String> {
    let protocol: Vec<u16> = "https\0".encode_utf16().collect();
    let mut path = [0u16; 1024];
    let mut length = path.len() as u32;
    // SAFETY: the strings are terminated and the buffer and its length belong together.
    let result = unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_EXECUTABLE,
            protocol.as_ptr(),
            std::ptr::null(),
            path.as_mut_ptr(),
            &mut length,
        )
    };
    let end = path.iter().position(|unit| *unit == 0)?;
    (result >= 0 && end > 0).then(|| String::from_utf16_lossy(&path[..end]))
}

/// The Start entry of the browser at `exe`. Its ID is the path, or a short name such as "MSEdge".
pub fn browser_app<'a>(exe: &str, apps: &'a [StartApp]) -> Option<&'a StartApp> {
    let stem = std::path::Path::new(exe).file_stem()?.to_str()?;
    apps.iter()
        .find(|app| app.id.eq_ignore_ascii_case(exe))
        .or_else(|| apps.iter().find(|app| app.id.eq_ignore_ascii_case(stem)))
        .or_else(|| resolve(stem, apps))
}

fn parse(json: &str) -> Vec<StartApp> {
    let list: Vec<Value> = serde_json::from_str(json).unwrap_or_default();
    list.iter()
        .filter_map(|app| {
            let text = |field: &str| app[field].as_str().filter(|text| !text.is_empty());
            Some(StartApp {
                name: text("Name")?.to_owned(),
                // Web links and game links are Start entries too, but not for `launch_app`.
                id: text("AppID").filter(|id| !id.contains("://"))?.to_owned(),
            })
        })
        .collect()
}

/// Empty when Windows does not answer, which leaves every app command to the agent.
pub fn installed() -> Vec<StartApp> {
    let mut command = process::command(Path::new("powershell.exe"));
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-StartApps | ConvertTo-Json -Compress",
    ]);
    match process::run(&mut command, Duration::from_secs(20)) {
        Some((0, json)) => parse(json.trim_start_matches('\u{feff}').trim()),
        _ => vec![],
    }
}

/// The windows of `app`, or none when they belong to more than one program.
/// A title only counts whole or as the usual "document - App" ending, so a browser tab that
/// mentions the app never matches.
pub fn windows_of(app: &StartApp, windows: &[AppWindow]) -> Vec<String> {
    let name = app.name.to_lowercase();
    let ending = format!(" - {name}");
    let found: Vec<_> = windows
        .iter()
        .filter(|window| {
            // Edge puts a zero-width space in its title.
            let title = window.title.replace('\u{200b}', "").trim().to_lowercase();
            let exe = window.exe.to_lowercase();
            title == name
                || title.ends_with(&ending)
                || exe
                    .strip_suffix(".exe")
                    .is_some_and(|exe| exe == key(&name))
        })
        .collect();
    if found.iter().any(|w| w.exe != found[0].exe) {
        return vec![];
    }
    found.into_iter().map(|window| window.id.clone()).collect()
}

/// The titles of the visible child windows of the window in front. A webview browser such as
/// Hytam keeps its own name on the window and puts the page title on a child.
pub fn page_titles() -> String {
    unsafe extern "system" fn visit(window: HWND, titles: LPARAM) -> i32 {
        // SAFETY: `titles` is the string below, alive and unshared during EnumChildWindows.
        let titles = unsafe { &mut *(titles as *mut String) };
        let mut title = [0u16; 512];
        // SAFETY: the buffer and its length belong together.
        let length = unsafe {
            if IsWindowVisible(window) == 0 {
                return 1;
            }
            GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32)
        };
        if length > 0 {
            titles.push_str(&String::from_utf16_lossy(&title[..length as usize]));
            titles.push('\n');
        }
        1
    }
    let mut titles = String::new();
    // SAFETY: a plain query.
    let front = unsafe { GetForegroundWindow() };
    // Without a parent, EnumChildWindows lists every window on the desktop.
    if front.is_null() {
        return titles;
    }
    // SAFETY: the callback only runs inside this call.
    unsafe { EnumChildWindows(front, Some(visit), &raw mut titles as LPARAM) };
    titles
}

/// The front window's own title, then those of its children.
pub fn front_titles() -> String {
    let mut title = [0u16; 512];
    // SAFETY: the buffer and its length belong together, and no window only gives 0.
    let length = unsafe {
        GetWindowTextW(
            GetForegroundWindow(),
            title.as_mut_ptr(),
            title.len() as i32,
        )
    };
    let title = String::from_utf16_lossy(&title[..length.max(0) as usize]);
    format!("{title}\n{}", page_titles())
}

/// Titled windows a user can see or restore, without this process's own.
pub fn open_windows() -> Vec<AppWindow> {
    unsafe extern "system" fn visit(window: HWND, list: LPARAM) -> i32 {
        // SAFETY: `list` is the vector below, alive and unshared during EnumWindows.
        let list = unsafe { &mut *(list as *mut Vec<AppWindow>) };
        let mut title = [0u16; 512];
        let mut owner = 0;
        // SAFETY: plain window queries. A handle that went stale only makes a call fail.
        let length = unsafe {
            GetWindowThreadProcessId(window, &mut owner);
            if IsWindowVisible(window) == 0
                || GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0
                || process::cloaked(window)
            {
                return 1;
            }
            GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32)
        };
        if length > 0 && owner != std::process::id() {
            list.push(AppWindow {
                id: format!("{:#x}", window as usize),
                title: String::from_utf16_lossy(&title[..length as usize]),
                exe: executable(owner),
            });
        }
        1
    }
    let mut list: Vec<AppWindow> = vec![];
    // SAFETY: the callback runs only inside this call.
    unsafe { EnumWindows(Some(visit), &raw mut list as LPARAM) };
    list
}

/// Names that `windows` show, for the recognizer: the app at the end of a title and the person in an
/// open Discord chat. Documents and pages are left out, and so is everything after a dozen names.
pub fn names_in(windows: &[AppWindow]) -> Vec<String> {
    let mut names: Vec<String> = vec![];
    for window in windows {
        let title = window.title.replace('\u{200b}', "");
        let mut parts: Vec<_> = title.split(" - ").map(str::trim).collect();
        let app = parts.pop().unwrap_or_default();
        let chat = parts
            .first()
            .filter(|_| app == "Discord")
            .and_then(|chat| chat.split_once('@'))
            .map(|(_, name)| name);
        for name in [Some(app), chat].into_iter().flatten() {
            let plain = |c: char| c.is_alphanumeric() || c == ' ';
            if name.chars().count() >= 3
                && name.split(' ').count() <= 3
                && name.chars().all(plain)
                && !names.iter().any(|known| known == name)
            {
                names.push(name.to_owned());
            }
        }
    }
    names.truncate(12);
    names
}

fn executable(process: u32) -> String {
    let mut path = [0u16; 1024];
    let mut length = path.len() as u32;
    // SAFETY: the buffer outlives the call and `length` is its size. The handle is closed once.
    let known = unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
        if handle.is_null() {
            return String::new();
        }
        let known = QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut length);
        CloseHandle(handle);
        known
    };
    if known == 0 {
        return String::new();
    }
    let path = String::from_utf16_lossy(&path[..length as usize]);
    path.rsplit('\\').next().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_browser_is_the_start_entry_of_the_default_program() {
        let app = |name: &str, id: &str| StartApp {
            name: name.into(),
            id: id.into(),
        };
        let apps = [
            app("Microsoft Edge", "MSEdge"),
            app("Hytam", r"C:\Apps\Hytam\hytam.exe"),
            app("Google Chrome", "Chrome"),
        ];
        let picked = |exe| browser_app(exe, &apps).map(|app| app.name.as_str());
        assert_eq!(picked(r"C:\Apps\Hytam\Hytam.exe"), Some("Hytam"));
        assert_eq!(picked(r"C:\x\msedge.exe"), Some("Microsoft Edge"));
        assert_eq!(picked(r"C:\x\chrome.exe"), Some("Google Chrome"));
        assert_eq!(picked(r"C:\x\other.exe"), None);
    }

    use super::*;

    fn app(name: &str, id: &str) -> StartApp {
        StartApp {
            name: name.into(),
            id: id.into(),
        }
    }

    #[test]
    fn only_an_unambiguous_name_resolves() {
        let apps = [
            app("Google Chrome", "Chrome"),
            app("Chrome Remote Desktop", "Remote"),
            app("Blender 5.2", "Blender"),
            app("FigCraft", "Fig"),
            app("YouTube Music", "Music"),
            app("Paint 3D", "Paint3D"),
            app("Maintenance Tool", "One"),
            app("Maintenance Tool", "Two"),
            app("Studio 1", "S1"),
            app("Studio 2", "S2"),
            app("Word", "Word"),
            app("Word", "Word"),
        ];
        for (name, id) in [
            ("chrome", Some("Chrome")),
            ("google chrome", Some("Chrome")),
            ("blender", Some("Blender")),
            ("fig craft", Some("Fig")),
            ("word", Some("Word")),
            ("youtube", None),
            ("paint", None),
            ("maintenance tool", None),
            ("studio", None),
            ("studio 2", Some("S2")),
            ("remote", None),
            ("", None),
        ] {
            let found = resolve(name, &apps).map(|app| app.id.as_str());
            assert_eq!(found, id, "{name}");
        }
    }

    #[test]
    fn a_misspelt_name_resolves_by_its_consonants() {
        let apps = [app("Herdr", "H"), app("Steam", "S"), app("Stim", "T")];
        let heard = |name: &str| resolve_heard(name, &apps).map(|app| app.id.as_str());
        assert_eq!(heard("herder"), Some("H"));
        assert_eq!(heard("steam"), Some("S"));
        assert_eq!(heard("stom"), None);
        assert_eq!(heard("hd"), None);
    }

    #[test]
    fn only_short_app_and_chat_names_help_the_recognizer() {
        let titles = [
            "(2) @kopi susu - Discord",
            "Resep nasi goreng - YouTube - Brave",
            "C:\\Windows\\system32\\cmd.exe",
            "Satu dua tiga empat lima",
            "Brave",
        ];
        let windows = titles.map(|title| AppWindow {
            id: "0x1".into(),
            title: title.into(),
            exe: "x.exe".into(),
        });
        assert_eq!(names_in(&windows), ["Discord", "kopi susu", "Brave"]);
    }

    #[test]
    fn start_menu_links_are_not_apps() {
        let json = r#"[{"Name":"Word","AppID":"Office.Word"},{"Name":"Game","AppID":"steam://rungameid/1"},{"Name":"","AppID":"x"}]"#;
        assert_eq!(parse(json), [app("Word", "Office.Word")]);
        assert_eq!(parse("not json"), []);
    }

    #[test]
    fn windows_match_by_program_or_whole_title() {
        let window = |id: &str, title: &str, exe: &str| AppWindow {
            id: id.into(),
            title: title.into(),
            exe: exe.into(),
        };
        let mut windows = vec![
            window("0x1", "Surat - Word", "WINWORD.EXE"),
            window("0x2", "Word of the day - Google Chrome", "chrome.exe"),
            window("0x3", "Some song", "Spotify.exe"),
            window("0x4", "Baru - Microsoft\u{200b} Edge", "msedge.exe"),
            window("0x5", "Calculator", "ApplicationFrameHost.exe"),
            window("0x6", "Laporan - Word", "WINWORD.EXE"),
        ];
        let of = |name: &str, windows: &[AppWindow]| windows_of(&app(name, "x"), windows);
        assert_eq!(of("Word", &windows), ["0x1", "0x6"]);
        assert_eq!(of("Spotify", &windows), ["0x3"]);
        assert_eq!(of("Microsoft Edge", &windows), ["0x4"]);
        assert_eq!(of("Calculator", &windows), ["0x5"]);
        assert!(of("Discord", &windows).is_empty());
        // Another program that ends its title the same way makes it unclear.
        windows.push(window("0x7", "Notes - Word", "other.exe"));
        assert!(of("Word", &windows).is_empty());
    }
}
