//! Discord, in-app editing and app commands as fixed steps over `lucius mcp`, without a model.
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

use crate::apps;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    pub chat: String,
    pub message: Option<String>,
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static pattern")
}

/// The request without politeness. `None` when it holds a line break or another control
/// character, because typing one could press Enter.
fn plain(input: &str) -> Option<&str> {
    static POLITE: LazyLock<Regex> =
        LazyLock::new(|| regex(r"(?i)^(?:(?:coba|tolong|lucius)[,.]? )+"));
    let text = input.trim();
    if text.contains(char::is_control) {
        return None;
    }
    Some(&text[POLITE.find(text).map_or(0, |found| found.end())..])
}

/// A Discord request. It must say "di discord", since names and verbs alone fit other apps too.
pub fn parse(input: &str) -> Option<Recipe> {
    static FIND: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"(?i)^cari (?:di discord (?:namanya |nama )?(.+)|(?:namanya |nama )?(.+) di discord)$",
        )
    });
    static SEND: LazyLock<Regex> =
        LazyLock::new(|| regex(r"(?i)^(?:kirim|chat)(?:kan|in)? (.+) ke (.+?) di discord$"));
    static ELSEWHERE: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"(?i)\b(email|e-?mail|wa|whatsapp|telegram|file|folder|drive|screenshot|foto|gambar|video)\b",
        )
    });
    let text = plain(input)?.trim_end_matches(['.', '!', '?']);
    if let Some(found) = FIND.captures(text) {
        let chat = found.get(1).or(found.get(2))?;
        return Some(Recipe {
            chat: chat.as_str().to_owned(),
            message: None,
        });
    }
    let found = SEND.captures(text)?;
    if ELSEWHERE.is_match(text) {
        return None;
    }
    Some(Recipe {
        chat: found[2].to_owned(),
        message: Some(found[1].to_owned()),
    })
}

/// The open chat must be a direct message named exactly as asked, or nothing is sent.
/// shortcut: two people with the same display name look alike here, tell them apart once Discord
/// shows more than the name in its title.
pub fn is_chat(title: &str, chat: &str) -> bool {
    static TITLE: LazyLock<Regex> = LazyLock::new(|| regex(r"^(?:\(\d+\) )?@(.+) - Discord$"));
    TITLE
        .captures(title)
        .is_some_and(|open| open[1].to_lowercase() == chat.to_lowercase())
}

/// One edit in the app in front. None of them presses Enter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    Type(String),
    /// The command as spoken and its keys.
    Press(&'static str, &'static [&'static str]),
    /// A scroll said with "N kali".
    Repeat(Box<Edit>, u8),
}

pub fn is_scroll(edit: &Edit) -> bool {
    match edit {
        Edit::Press(name, _) => name.starts_with("scroll"),
        Edit::Repeat(edit, _) => is_scroll(edit),
        Edit::Type(_) => false,
    }
}

/// A bare "lagi": do the last scroll once more.
pub fn repeats(input: &str) -> bool {
    static AGAIN: LazyLock<Regex> = LazyLock::new(|| {
        regex(r"(?i)^(?:(?:sekali|sekarang)\s+)?lagi(?:\s+(?:dong|ya|deh|coba))*[.!]*$")
    });
    plain(input).is_some_and(|text| AGAIN.is_match(text))
}

const EDITS: [(&str, &[&str]); 8] = [
    ("simpan", &["Ctrl", "s"]),
    ("undo", &["Ctrl", "z"]),
    ("redo", &["Ctrl", "y"]),
    ("pilih semua", &["Ctrl", "a"]),
    ("salin", &["Ctrl", "c"]),
    ("tempel", &["Ctrl", "v"]),
    ("tab baru", &["Ctrl", "t"]),
    ("tutup tab", &["Ctrl", "w"]),
];

/// Exact phrases only. Text that seems to go on with another step or to name a place is for the
/// agent.
pub fn parse_edit(input: &str) -> Option<Edit> {
    static TYPE: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^ketik (.+)$"));
    static MORE: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"(?i)\b(?:lalu|terus|trus|kemudian|then|dan (?:kirim|simpan|tekan|enter))\b|\b(?:di|ke|in|into) \S+(?: \S+)?$",
        )
    });
    let text = plain(input)?;
    if let Some(found) = TYPE.captures(text) {
        return (!MORE.is_match(&found[1])).then(|| Edit::Type(found[1].to_owned()));
    }
    static SCROLL: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"(?i)^(?:(?:eh|lanjut|mau)[,\s]+)*(?:scroll|sekrol|skrol|scrol)(?:\s+(?:ke\s+)?(bawah|atas))?((?:\s+(?:tiktok|you\s?tube|shorts?|video)(?:-?nya)?(?:\s+saya)?)*)(?:[,\s]+(?:lagi|dong|ya|deh|de|eh|lah|coba|sekali|(\d+|dua|tiga|empat|lima)\s+kali))*[.!]*$",
        )
    });
    // "Scroll lagi, scroll lagi" is one request.
    let mut parts = text
        .split([',', '.', '!'])
        .map(str::trim)
        .filter(|part| !part.is_empty());
    let first = parts.next().unwrap_or_default();
    let said_once = if parts.all(|part| part.eq_ignore_ascii_case(first)) {
        first
    } else {
        text
    };
    if let Some(found) = SCROLL.captures(said_once) {
        let up = found
            .get(1)
            .is_some_and(|way| way.as_str().eq_ignore_ascii_case("atas"));
        let said = found[2].to_lowercase();
        let video = said.contains("video") || said.contains("short");
        let times =
            found
                .get(3)
                .map_or(1, |number| match number.as_str().to_lowercase().as_str() {
                    "dua" => 2,
                    "tiga" => 3,
                    "empat" => 4,
                    "lima" => 5,
                    digits => digits.parse::<u8>().unwrap_or(5).clamp(1, 5),
                });
        let press = match (up, video) {
            (true, false) => Edit::Press("scroll atas", &["PageUp"]),
            (false, false) => Edit::Press("scroll bawah", &["PageDown"]),
            (true, true) => Edit::Press("scroll video atas", &["PageUp"]),
            (false, true) => Edit::Press("scroll video bawah", &["PageDown"]),
        };
        return Some(if times > 1 {
            Edit::Repeat(Box::new(press), times)
        } else {
            press
        });
    }
    let phrase = text.trim_end_matches(['.', '!']).to_lowercase();
    EDITS
        .iter()
        .find(|(name, _)| *name == phrase)
        .map(|(name, chord)| Edit::Press(name, chord))
}

/// A Shorts title looks like any video title, so every titled YouTube page gets arrows.
/// The home page is titled just "YouTube" and keeps the page keys.
fn short_videos(name: &str, title: &str) -> bool {
    title.contains(" - YouTube") || title.contains("YouTube") && name.contains("video")
}

/// Whether the keys mean in `app` what the phrase says. Ctrl+C stops a program in a terminal,
/// a paste runs there, File Explorer edits files, and Ctrl+T or Ctrl+W vary outside browsers.
fn fits(edit: &Edit, app: &str) -> bool {
    let app = app.to_lowercase();
    let explorer = app == "explorer.exe";
    match edit {
        Edit::Repeat(edit, _) => fits(edit, &app),
        Edit::Press("tab baru" | "tutup tab", _) => {
            explorer
                || matches!(
                    &*app,
                    "chrome.exe"
                        | "hytam.exe"
                        | "msedge.exe"
                        | "brave.exe"
                        | "firefox.exe"
                        | "vivaldi.exe"
                        | "opera.exe"
                        | "zen.exe"
                )
        }
        Edit::Type(_) => !explorer,
        Edit::Press(..) => {
            !explorer
                && !matches!(
                    &*app,
                    "windowsterminal.exe"
                        | "openconsole.exe"
                        | "conhost.exe"
                        | "cmd.exe"
                        | "powershell.exe"
                        | "pwsh.exe"
                        | "mintty.exe"
                        | "alacritty.exe"
                        | "wezterm-gui.exe"
                )
        }
    }
}

/// The line to `lucius mcp`.
pub trait Transport {
    fn request(&mut self, method: &str, params: Value) -> Result<Value, String>;
    fn notify(&mut self, method: &str) -> Result<(), String>;
    fn pause(&mut self, ms: u64);
    fn cancelled(&self) -> bool;
}

struct Desktop<'a, T> {
    line: &'a mut T,
    handle: Option<Value>,
}

impl<'a, T: Transport> Desktop<'a, T> {
    fn open(line: &'a mut T) -> Result<Self, String> {
        line.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "lucius-widget", "version": "1" }
            }),
        )?;
        line.notify("notifications/initialized")?;
        Ok(Self { line, handle: None })
    }

    fn call(&mut self, name: &str, mut arguments: Value) -> Result<Value, String> {
        if self.line.cancelled() {
            return Err("Cancelled.".into());
        }
        if let Some(handle) = &self.handle {
            arguments["state_handle"] = handle.clone();
        }
        let result = self.line.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )?;
        let body = result["content"]
            .as_array()
            .and_then(|parts| parts.iter().find(|part| part["type"] == "text"))
            .and_then(|part| part["text"].as_str())
            .unwrap_or_default();
        if result["isError"] == true {
            return Err(failure(body));
        }
        let data: Value = serde_json::from_str(body).unwrap_or_default();
        let handles = [&result["_meta"]["state_handle"], &data["state_handle"]];
        if let Some(handle) = handles.into_iter().find(|handle| handle.is_string()) {
            self.handle = Some(handle.clone());
        }
        Ok(data)
    }

    /// The program and title of the window in front, empty when unknown.
    fn front(&mut self) -> Result<(String, String), String> {
        let data = self.call("desktop_observe", json!({ "max_size": [480, 300] }))?;
        let active = if data["active_window"].is_object() {
            &data["active_window"]
        } else {
            &data["observation"]["active_window"]
        };
        let text = |field: &str| active[field].as_str().unwrap_or_default().to_owned();
        Ok((text("app"), text("title")))
    }

    /// One native action on an exact target.
    fn semantic(&mut self, intent: &str, target: &str) -> Result<(), String> {
        self.front()?;
        self.call(
            "desktop_act",
            json!({ "update": { "semantic_action": {
                "intent": intent, "target": target, "expected_effect": intent
            } } }),
        )?;
        Ok(())
    }

    /// The title of the Discord window in front, or an error when anything else is there.
    fn window(&mut self) -> Result<String, String> {
        let (app, title) = self.front()?;
        if !app.eq_ignore_ascii_case("discord.exe") {
            return Err("Discord tidak di depan, jadi tidak ada yang diketik.".into());
        }
        Ok(title)
    }

    fn act(&mut self, action: Value) -> Result<(), String> {
        self.window()?;
        self.call("desktop_act", json!({ "action": action }))?;
        self.line.pause(400);
        Ok(())
    }
}

pub fn run(line: &mut impl Transport, recipe: &Recipe) -> Result<(), String> {
    let chat = &recipe.chat;
    let mut desktop = Desktop::open(line)?;
    desktop.act(json!({ "key": { "chord": ["Ctrl", "k"] } }))?;
    desktop.act(json!({ "text": chat }))?;
    desktop.line.pause(500);
    desktop.act(json!({ "key": { "chord": ["Enter"] } }))?;
    desktop.line.pause(600);
    let title = desktop.window()?;
    let Some(message) = &recipe.message else {
        return if is_chat(&title, chat) {
            Ok(())
        } else {
            Err(format!(
                "Chat {chat} tidak ketemu. Yang terbuka \"{title}\"."
            ))
        };
    };
    if !is_chat(&title, chat) {
        return Err(format!(
            "Yang terbuka \"{title}\", bukan {chat}. Pesan tidak dikirim."
        ));
    }
    desktop.act(json!({ "text": message }))?;
    if !is_chat(&desktop.window()?, chat) {
        return Err("Chat berganti. Pesan sudah diketik tapi tidak dikirim.".into());
    }
    desktop.act(json!({ "key": { "chord": ["Enter"] } }))
}

/// `false` means the keys do not fit the app in front, and nothing was pressed.
pub fn edit(line: &mut impl Transport, edit: &Edit) -> Result<bool, String> {
    let mut desktop = Desktop::open(line)?;
    let (app, title) = desktop.front()?;
    if app.is_empty() || app.eq_ignore_ascii_case("lucius-widget.exe") {
        return Err("Klik dulu aplikasi yang mau diedit, lalu ulangi.".into());
    }
    if !fits(edit, &app) {
        return Ok(false);
    }
    let (edit, times) = match edit {
        Edit::Repeat(edit, times) => (&**edit, *times),
        _ => (edit, 1),
    };
    let action = match edit {
        // Never nested.
        Edit::Repeat(..) => return Ok(false),
        Edit::Type(text) => json!({ "text": text }),
        // TikTok ignores arrows and page keys in Hytam, but takes the mouse wheel.
        Edit::Press(name, _)
            if name.starts_with("scroll") && title.contains("TikTok")
                || name.starts_with("scroll") && apps::page_titles().contains("TikTok") =>
        {
            let delta = if name.ends_with("atas") { 1 } else { -1 };
            json!({ "scroll": { "target": { "point": { "x": 0.5, "y": 0.5 } }, "delta": delta } })
        }
        // YouTube Shorts goes to the next video with an arrow, not a page key.
        Edit::Press(name, _)
            if name.starts_with("scroll")
                && short_videos(name, &format!("{title}\n{}", apps::page_titles())) =>
        {
            let arrow = if name.ends_with("atas") { "Up" } else { "Down" };
            json!({ "key": { "chord": [arrow] } })
        }
        Edit::Press(_, chord) => json!({ "key": { "chord": chord } }),
    };
    for turn in 0..times {
        if turn > 0 {
            desktop.line.pause(400);
            // Stops when another app came to the front.
            if desktop.front()?.0 != app {
                break;
            }
        }
        desktop.call("desktop_act", json!({ "action": action }))?;
    }
    Ok(true)
}

/// Runs a native action such as `launch_app` once per target, each an exact app, window ID or address.
pub fn native(line: &mut impl Transport, intent: &str, targets: &[String]) -> Result<(), String> {
    let mut desktop = Desktop::open(line)?;
    for target in targets {
        desktop.semantic(intent, target)?;
    }
    Ok(())
}

/// Brings `window` to the front, and launches `app` when that does not work.
pub fn focus(line: &mut impl Transport, window: &str, app: &str) -> Result<(), String> {
    let mut desktop = Desktop::open(line)?;
    desktop
        .semantic("focus_window", window)
        .or_else(|_| desktop.semantic("launch_app", app))
}

/// The sentence in a failed tool result, which comes as `{"status":"failed","reason":"..."}`.
fn failure(body: &str) -> String {
    let reason = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|data| data["reason"].as_str().map(str::to_owned));
    match reason {
        Some(reason) => reason,
        None if body.is_empty() => "Desktop action failed.".into(),
        None => body.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_shows_its_reason_without_json() {
        assert_eq!(
            failure(r#"{"reason":"Not found.","status":"failed"}"#),
            "Not found."
        );
        assert_eq!(failure("plain"), "plain");
        assert_eq!(failure(""), "Desktop action failed.");
    }

    const OPEN: &str = "@kopi susu - Discord";

    /// Discord as a list of window titles: one per observation, the last one repeats.
    struct Fake {
        app: &'static str,
        titles: Vec<&'static str>,
        typed: Vec<String>,
        observed: usize,
        cancel_after: usize,
        /// A native intent that fails.
        refuses: &'static str,
    }

    fn fake(titles: &[&'static str]) -> Fake {
        Fake {
            app: "Discord.exe",
            titles: titles.to_vec(),
            typed: vec![],
            observed: 0,
            cancel_after: usize::MAX,
            refuses: "",
        }
    }

    impl Transport for Fake {
        fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
            if method == "initialize" {
                return Ok(json!({}));
            }
            let arguments = &params["arguments"];
            // Every call after the first observation must carry the handle.
            assert_eq!(arguments["state_handle"].is_string(), self.observed > 0);
            let body = if params["name"] == "desktop_observe" {
                let title = self.titles[self.observed.min(self.titles.len() - 1)];
                self.observed += 1;
                json!({ "active_window": { "app": self.app, "title": title }, "state_handle": "h" })
            } else {
                let action = &arguments["action"];
                let chord = action["key"]["chord"].as_array().into_iter().flatten();
                let chord: Vec<_> = chord.filter_map(Value::as_str).collect();
                let native = &arguments["update"]["semantic_action"];
                let text = match native["intent"].as_str() {
                    Some(intent) => Some(format!("{intent} {}", native["target"])),
                    None => action["text"].as_str().map(str::to_owned),
                };
                self.typed.push(text.unwrap_or_else(|| chord.join("+")));
                if native["intent"] == self.refuses {
                    return Ok(json!({ "isError": true, "content": [] }));
                }
                json!({})
            };
            Ok(json!({ "content": [{ "type": "text", "text": body.to_string() }] }))
        }
        fn notify(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn pause(&mut self, _: u64) {}
        fn cancelled(&self) -> bool {
            self.typed.len() >= self.cancel_after
        }
    }

    fn recipe(chat: &str, message: Option<&str>) -> Recipe {
        Recipe {
            chat: chat.into(),
            message: message.map(Into::into),
        }
    }

    #[test]
    fn parses_only_discord_requests() {
        for (said, expected) in [
            (
                "Kirim hitam ke kopi susu di Discord.",
                Some(recipe("kopi susu", Some("hitam"))),
            ),
            (
                "Tolong, kirimkan halo semua ke general di discord!",
                Some(recipe("general", Some("halo semua"))),
            ),
            ("coba cari nama budi di discord", Some(recipe("budi", None))),
            ("cari di discord budi", Some(recipe("budi", None))),
            ("cari budi", None),
            ("cari cara install discord di youtube", None),
            ("kirim tugas ke classroom", None),
            ("kirim screenshot ke kopi susu", None),
            ("kirim screenshot ke kopi susu di discord", None),
            ("kirim halo ke budi", None),
            ("kirim halo\rsemua ke budi di discord", None),
            ("kirim halo ke budi di discord terus tutup", None),
            ("kirim email ke budi", None),
            ("kirim halo ke budi di whatsapp", None),
            ("kirim file ini ke budi", None),
            ("buka discord", None),
        ] {
            assert_eq!(parse(said), expected, "{said}");
        }
    }

    #[test]
    fn chat_title_must_match_exactly() {
        for (title, chat, same) in [
            (OPEN, "Kopi Susu", true),
            ("(3) @Kopi Susu - Discord", "kopi susu", true),
            ("(3) #general | My Server - Discord", "general", false),
            ("#kopi susu - Discord", "kopi susu", false),
            ("@kopisusu - Discord", "kopi susu", false),
            ("@kopi susu | fans - Discord", "kopi susu", false),
            ("@kopi susu fans - Discord", "kopi susu", false),
            ("Friends - Discord", "friends", false),
            ("@kopi susu - Notepad", "kopi susu", false),
        ] {
            assert_eq!(is_chat(title, chat), same, "{title}");
        }
    }

    #[test]
    fn sends_with_a_fixed_key_sequence() {
        let mut fake = fake(&[OPEN]);
        let reply = run(&mut fake, &recipe("kopi susu", Some("hitam")));
        assert_eq!(reply, Ok(()));
        assert_eq!(
            fake.typed,
            ["Ctrl+k", "kopi susu", "Enter", "hitam", "Enter"]
        );
        // One foreground check before each of five actions, plus one title check before
        // typing the message and one before sending it.
        assert_eq!(fake.observed, 7);
    }

    #[test]
    fn never_types_into_another_chat_or_app() {
        let mut other_chat = fake(&["@kopi susu fans - Discord"]);
        let error = run(&mut other_chat, &recipe("kopi susu", Some("hitam"))).unwrap_err();
        assert!(error.contains("tidak dikirim"));
        assert_eq!(other_chat.typed, ["Ctrl+k", "kopi susu", "Enter"]);

        let mut other_app = fake(&[OPEN]);
        other_app.app = "Notepad.exe";
        let error = run(&mut other_app, &recipe("kopi susu", Some("hitam"))).unwrap_err();
        assert!(error.contains("tidak di depan"));
        assert!(other_app.typed.is_empty());
    }

    #[test]
    fn a_chat_that_changes_after_typing_is_not_sent() {
        let mut fake = fake(&[OPEN, OPEN, OPEN, OPEN, OPEN, "@budi - Discord"]);
        let error = run(&mut fake, &recipe("kopi susu", Some("hitam"))).unwrap_err();
        assert!(error.contains("Chat berganti"));
        assert_eq!(fake.typed, ["Ctrl+k", "kopi susu", "Enter", "hitam"]);
    }

    #[test]
    fn finding_reports_what_opened_and_cancel_stops() {
        let find = recipe("budi", None);
        assert_eq!(run(&mut fake(&["@budi - Discord"]), &find), Ok(()));
        let error = run(&mut fake(&["Friends - Discord"]), &find).unwrap_err();
        assert!(error.contains("tidak ketemu") && error.contains("Friends"));
        let mut cancelled = fake(&["@budi - Discord"]);
        cancelled.cancel_after = 1;
        assert_eq!(run(&mut cancelled, &find).unwrap_err(), "Cancelled.");
        assert_eq!(cancelled.typed, ["Ctrl+k"]);
    }

    #[test]
    fn scrolling_needs_no_agent() {
        let down = Some(Edit::Press("scroll bawah", &["PageDown"]));
        for said in [
            "scroll lagi",
            "Lanjut scroll TikTok saya.",
            "sekrol lagi eh",
            "tolong scroll ke bawah",
        ] {
            assert_eq!(parse_edit(said), down, "{said}");
        }
        assert_eq!(
            parse_edit("scroll ke atas"),
            Some(Edit::Press("scroll atas", &["PageUp"]))
        );
        for said in [
            "scroll videonya",
            "scroll video YouTube-nya.",
            "scroll shorts lagi",
        ] {
            let down = Some(Edit::Press("scroll video bawah", &["PageDown"]));
            assert_eq!(parse_edit(said), down, "{said}");
        }
        let youtube = "Lucu - YouTube - Hytam";
        assert!(short_videos("scroll video bawah", youtube));
        assert!(short_videos("scroll bawah", youtube));
        assert!(!short_videos("scroll bawah", "(3) YouTube - Hytam"));
        assert_eq!(parse_edit("mau scroll deh."), parse_edit("scroll lagi"));
        assert!(!short_videos("scroll video bawah", "Video - Notepad"));
        for said in [
            "scroll sampai ketemu video kucing",
            "scroll lalu klik like",
            "jangan scroll lagi",
        ] {
            assert_eq!(parse_edit(said), None, "{said}");
        }
    }

    #[test]
    fn scrolls_can_be_doubled_counted_and_repeated() {
        let down = Edit::Press("scroll bawah", &["PageDown"]);
        for said in [
            "scroll coba",
            "Scroll lagi, scroll lagi.",
            "scroll sekali lagi",
        ] {
            assert_eq!(parse_edit(said), Some(down.clone()), "{said}");
        }
        let times = |times| Some(Edit::Repeat(Box::new(down.clone()), times));
        assert_eq!(parse_edit("scroll dua kali"), times(2));
        assert_eq!(parse_edit("scroll 9 kali"), times(5));
        assert_eq!(parse_edit("scroll ke bawah, scroll ke atas"), None);
        let mut line = fake(&["x"]);
        line.app = "chrome.exe";
        assert_eq!(edit(&mut line, &times(3).unwrap()), Ok(true));
        assert_eq!(line.typed.len(), 3);
        for said in ["lagi", "Sekali lagi.", "sekarang lagi"] {
            assert!(repeats(said), "{said}");
        }
        for said in ["lagi apa", "ketik lagi", "sekarang"] {
            assert!(!repeats(said), "{said}");
        }
        assert!(is_scroll(&down) && !is_scroll(&Edit::Type("lagi".into())));
    }

    #[test]
    fn a_window_that_cannot_be_focused_is_launched() {
        let mut line = fake(&["x"]);
        line.refuses = "focus_window";
        assert_eq!(focus(&mut line, "0x1", "App"), Ok(()));
        assert_eq!(line.typed, [r#"focus_window "0x1""#, r#"launch_app "App""#]);
    }

    #[test]
    fn edits_are_exact_phrases() {
        let typed = |text: &str| Some(Edit::Type(text.to_owned()));
        for (said, expected) in [
            ("ketik Halo, dunia!", typed("Halo, dunia!")),
            ("Tolong ketik halo", typed("halo")),
            ("Simpan.", Some(Edit::Press("simpan", &["Ctrl", "s"]))),
            (
                "pilih semua",
                Some(Edit::Press("pilih semua", &["Ctrl", "a"])),
            ),
            ("Tutup tab", Some(Edit::Press("tutup tab", &["Ctrl", "w"]))),
            ("ketik", None),
            ("ketik halo\nsemua", None),
            ("ketik halo\rsemua", None),
            ("ketik halo terus kirim", None),
            ("ketik halo dan simpan", None),
            ("ketik halo di notepad", None),
            ("simpan file ini", None),
            ("tutup tab youtube", None),
            ("salin semua", None),
            ("enter", None),
            ("kirim", None),
        ] {
            assert_eq!(parse_edit(said), expected, "{said}");
        }
        assert!(EDITS.iter().all(|(_, chord)| !chord.contains(&"Enter")));
    }

    #[test]
    fn edits_press_keys_only_where_they_fit() {
        let run = |app: &'static str, said: &str| {
            let mut fake = fake(&["x"]);
            fake.app = app;
            (
                edit(&mut fake, &parse_edit(said).unwrap()),
                fake.typed.join(" "),
            )
        };
        for (app, said, keys) in [
            ("Notepad.exe", "simpan", "Ctrl+s"),
            ("Notepad.exe", "ketik halo", "halo"),
            ("chrome.exe", "tutup tab", "Ctrl+w"),
            ("explorer.exe", "tab baru", "Ctrl+t"),
            ("WindowsTerminal.exe", "ketik halo", "halo"),
            // Left to the agent.
            ("WindowsTerminal.exe", "salin", ""),
            ("WindowsTerminal.exe", "tempel", ""),
            ("explorer.exe", "undo", ""),
            ("Photoshop.exe", "tab baru", ""),
        ] {
            let (reply, typed) = run(app, said);
            assert_eq!(typed, keys, "{app} {said}");
            assert_eq!(reply.unwrap(), !keys.is_empty(), "{app} {said}");
        }
        for app in ["", "lucius-widget.exe"] {
            let (reply, typed) = run(app, "tempel");
            assert!(reply.is_err() && typed.is_empty(), "{app}");
        }
    }

    #[test]
    fn native_actions_use_the_exact_targets() {
        let mut fake = fake(&["x"]);
        let targets = ["0x1".to_owned(), "0x2".to_owned()];
        assert_eq!(native(&mut fake, "close_app", &targets), Ok(()));
        assert_eq!(fake.typed, [r#"close_app "0x1""#, r#"close_app "0x2""#]);
    }
}
