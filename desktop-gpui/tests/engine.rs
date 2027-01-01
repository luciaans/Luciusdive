//! The engine against real child processes, with examples/fake_lucius.rs as `lucius.exe` and as
//! the speech recognizer. Nothing here touches the desktop or the real daemon.
use lucius_widget::{
    apps::StartApp,
    audio::wav,
    engine::{Engine, Paths, Progress},
};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

struct Lab {
    dir: PathBuf,
    engine: Arc<Engine>,
    seen: Arc<Mutex<Vec<Progress>>>,
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "waiting for {what}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

impl Lab {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lucius-widget-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("lucius.toml"),
            "[aliases.phrases]\n\"Buka kalkulator\" = { launch_app = \"calculator\" }\n\"hapus anotasi\" = { action = \"clear\" }\n",
        )
        .unwrap();
        fs::write(
            dir.join("claude.json"),
            r#"{"enabledPlugins":{"a@b":true},"model":"sonnet"}"#,
        )
        .unwrap();
        let test = std::env::current_exe().unwrap();
        let fake = test
            .ancestors()
            .map(|dir| dir.join("examples/fake_lucius.exe"))
            .find(|path| path.exists())
            .expect("run plain `cargo test`, it builds examples/fake_lucius.rs");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let paths = Paths {
            root: dir.clone(),
            binary: fake.clone(),
            config: dir.join("lucius.toml"),
            workspace: dir.join("workspace"),
            python: fake,
            speech_script: dir.join("speech.py"),
            claude_settings: dir.join("claude.json"),
        };
        let claude = paths.binary.clone();
        let engine = Engine::new(paths, {
            let seen = seen.clone();
            move |progress| seen.lock().unwrap().push(progress)
        });
        // Never the real Start menu.
        let app = |name: &str, id: &str| StartApp {
            name: name.into(),
            id: id.into(),
        };
        let apps = vec![app("Contoso Notes", "Contoso.Notes!App")];
        engine.apps.set(apps).unwrap();
        // Never the real Claude Code.
        engine.claude.set(claude).unwrap();
        Self { dir, engine, seen }
    }

    fn ready(name: &str) -> Self {
        let lab = Self::new(name);
        lab.engine.start();
        wait_for("ready", || lab.saw(|p| p.stage.as_deref() == Some("ready")));
        lab
    }

    fn saw(&self, test: impl Fn(&Progress) -> bool) -> bool {
        self.seen.lock().unwrap().iter().any(test)
    }

    fn set(&self, name: &str, text: &str) {
        fs::write(self.dir.join(name), text).unwrap();
    }

    fn log(&self) -> Vec<String> {
        let log = fs::read_to_string(self.dir.join("log")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    fn count(&self, line: &str) -> usize {
        self.log().iter().filter(|entry| *entry == line).count()
    }

    fn say(&self, text: &str) -> Result<String, String> {
        self.engine.send(text)
    }

    /// Starts a command that never ends by itself.
    fn busy(&self) -> thread::JoinHandle<Result<String, String>> {
        let engine = self.engine.clone();
        let runs = self.count("run tunggu lama");
        let busy = thread::spawn(move || engine.send("tunggu lama"));
        wait_for("the long command", || self.count("run tunggu lama") > runs);
        busy
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.engine.shutdown();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn clip() -> Vec<u8> {
    wav(&[0.1; 100], 48_000)
}

#[test]
fn starts_one_daemon_prepares_the_workspace_and_stops_it() {
    let lab = Lab::ready("lifecycle");
    assert!(
        lab.saw(|p| p.agent.as_deref() == Some("agy") && p.mode.as_deref() == Some("standard"))
    );
    let started = lab
        .log()
        .into_iter()
        .filter(|line| line.starts_with("daemon run"));
    let started: Vec<_> = started.collect();
    assert_eq!(started.len(), 1);
    assert!(started[0].starts_with("daemon run 1 ") && !started[0].ends_with("run 1 "));
    let workspace = lab.dir.join("workspace");
    let opencode = fs::read(workspace.join("opencode.json")).unwrap();
    let config: serde_json::Value = serde_json::from_slice(&opencode).unwrap();
    assert_eq!(config["model"], "opencode/deepseek-v4.1-flash-free");
    assert_eq!(config["permission"]["*"], "deny");
    assert_eq!(config["permission"]["lucius_*"], "allow");
    for name in ["CLAUDE.md", "AGENTS.md", "GEMINI.md"] {
        let rules = fs::read_to_string(workspace.join(name)).unwrap();
        assert!(rules.starts_with("You are Lucius") && rules.contains("\n9. "));
    }
    let words = fs::read_to_string(lab.dir.join("words.txt")).unwrap();
    assert!(words.contains("Claude Code = "));
    let settings = fs::read(workspace.join(".claude/settings.local.json")).unwrap();
    let settings: serde_json::Value = serde_json::from_slice(&settings).unwrap();
    assert_eq!(settings["disableAllHooks"], true);
    assert_eq!(settings["enabledPlugins"]["a@b"], false);
    assert_eq!(settings["permissions"]["defaultMode"], "default");
    assert_eq!(
        settings["permissions"]["allow"],
        serde_json::json!(["mcp__lucius"])
    );
    assert!(
        settings["permissions"]["deny"]
            .as_array()
            .unwrap()
            .contains(&"Bash".into())
    );
    lab.engine.shutdown();
    assert_eq!(lab.count("daemon stop"), 1);
    assert!(lab.say("lanjut").is_err());
}

#[test]
fn never_stops_a_daemon_it_did_not_start() {
    let lab = Lab::new("foreign");
    lab.set("running", "");
    lab.engine.start();
    wait_for("ready", || lab.saw(|p| p.stage.as_deref() == Some("ready")));
    // Its agents would run without the widget's rules, but fixed steps need no agent.
    for command in ["lanjut", "Kirim hitam ke kopi susu di discord."] {
        assert!(lab.say(command).unwrap_err().contains("berjalan di latar"));
    }
    assert!(lab.say("undo").is_ok());
    assert!(lab.log().iter().all(|line| !line.starts_with("run")));
    lab.engine.shutdown();
    assert!(lab.log().iter().all(|line| !line.starts_with("daemon")));
}

#[test]
fn a_failed_status_check_is_not_an_outage() {
    let lab = Lab::ready("flicker");
    // Exit code 5: the daemon is busy.
    lab.set("status_code", "5");
    thread::sleep(Duration::from_millis(3500));
    fs::remove_file(lab.dir.join("status_code")).unwrap();
    assert!(!lab.saw(|p| p.error.is_some()));
    assert!(lab.say("lanjut").is_ok());
    let started = lab
        .log()
        .into_iter()
        .filter(|line| line.starts_with("daemon run"));
    assert_eq!(started.count(), 1);
    // A lasting failure is reported.
    lab.set("status_code", "5");
    wait_for("the outage", || {
        lab.saw(|p| {
            p.error.as_deref() == Some("Lucius lost its connection. Try your command again.")
        })
    });
}

#[test]
fn a_daemon_that_cannot_start_says_why() {
    let lab = Lab::new("crash");
    lab.set("crash", "");
    lab.engine.start();
    wait_for("the reason", || {
        lab.saw(|p| p.error.as_deref() == Some("Config is broken."))
    });
}

#[test]
fn commands_run_and_errors_surface() {
    let lab = Lab::ready("commands");
    // What DeskDive says about its own command is no answer.
    assert_eq!(lab.say("Tolong buka kalkulator.").unwrap(), "");
    assert_eq!(lab.count("run buka kalkulator"), 1);
    assert_eq!(lab.say("gagal").unwrap_err(), "Command failed");
    // A notice on stderr is not the error.
    assert_eq!(lab.say("senyap").unwrap_err(), "Command failed (code 1).");
    assert_eq!(
        lab.say("cara bikin asisten?").unwrap(),
        "Pertama, rekam suara.\n\nKedua, kirim ke model."
    );
    assert_eq!(lab.say("diam").unwrap(), "");
    // A refused launch is tried once more, other failures are not.
    assert_eq!(lab.say("buka goyah").unwrap(), "");
    assert_eq!(
        (lab.count("run buka goyah"), lab.count("run gagal")),
        (2, 1)
    );
    // Neither is a launch with more after it.
    assert!(lab.say("buka whatsapp terus kirim").is_err());
    assert_eq!(lab.count("run buka whatsapp terus kirim"), 1);
    assert_eq!(lab.say("Pakai Claude Code.").unwrap(), "");
    assert_eq!(lab.count("session select claude"), 1);
    assert_eq!(lab.count("run Pakai Claude Code."), 0);
    assert!(lab.say("  ").is_err() && lab.say(&"a".repeat(2001)).is_err());
}

#[test]
fn a_command_resumes_a_stopped_session_but_never_a_review() {
    let lab = Lab::ready("gates");
    lab.set("state", "paused");
    assert_eq!(lab.say("lanjut").unwrap(), "");
    for state in ["editing", "reviewing"] {
        lab.set("state", state);
        assert!(lab.say("lanjut").unwrap_err().contains("tinjauan"));
    }
    assert_eq!(
        (lab.count("session resume"), lab.count("run lanjut")),
        (1, 1)
    );
}

#[test]
fn cancel_stops_the_session_and_the_next_command_resumes_it() {
    let lab = Lab::ready("cancel");
    let busy = lab.busy();
    assert_eq!(
        lab.say("lanjut").unwrap_err(),
        "Invalid command or session is busy."
    );
    lab.engine.cancel();
    assert_eq!(busy.join().unwrap().unwrap_err(), "Cancelled.");
    assert_eq!(
        (lab.count("session stop"), lab.count("session resume")),
        (1, 0)
    );
    wait_for("the logged reason", || {
        fs::read_to_string(lab.dir.join("timing.jsonl"))
            .is_ok_and(|log| log.contains(r#""why":"Cancelled.""#))
    });
    assert_eq!(lab.say("lanjut").unwrap(), "");
    assert_eq!(lab.count("session resume"), 1);
}

#[test]
fn known_apps_and_edits_need_no_agent() {
    let lab = Lab::ready("jobs");
    lab.set("app", "Notepad.exe");
    let runs = || {
        let log = lab.log();
        log.iter().filter(|line| line.starts_with("run")).count()
    };
    assert_eq!(lab.say("Tolong buka Contoso Notes.").unwrap(), "");
    assert_eq!(
        lab.count(r#"act "launch_app" "Contoso.Notes!App""#),
        1,
        "{:?}",
        lab.log()
    );
    assert_eq!(lab.say("simpan").unwrap(), "");
    assert_eq!(lab.count(r#"act {"key":{"chord":["Ctrl","s"]}}"#), 1);
    assert_eq!(runs(), 0);
    // No tabs in this app, no window of that app, no such app: all for the agent.
    for command in ["tutup tab", "tutup contoso notes", "buka contoso"] {
        assert!(lab.say(command).is_ok());
        assert_eq!(lab.count(&format!("run {command}")), 1);
    }
}

#[test]
fn discord_recipe_types_only_into_the_named_chat() {
    let lab = Lab::ready("discord");
    let acts = || {
        lab.log()
            .iter()
            .filter(|line| line.starts_with("act"))
            .count()
    };
    assert_eq!(lab.say("Kirim hitam ke kopi susu di Discord.").unwrap(), "");
    assert_eq!((lab.count("run buka discord"), acts()), (1, 5));
    lab.set("title", "@kopi susu fans - Discord");
    assert!(
        lab.say("Kirim hitam ke kopi susu di Discord.")
            .unwrap_err()
            .contains("tidak dikirim")
    );
    assert_eq!(acts(), 5 + 3);
}

#[test]
fn voice_is_transcribed_and_a_broken_recognizer_restarts() {
    let lab = Lab::ready("voice");
    lab.set("transcript", "Jam berapa sekarang?");
    let hear = || lab.engine.hear(&clip()).0.command;
    assert_eq!(hear(), Ok(Some("Jam berapa sekarang?".into())));
    // Nothing to do, and no reason to stop listening.
    for nothing in [
        " ",
        "Stop.",
        "Lucius, berhenti!",
        "Eh, oke.",
        "Halo Lucius",
        "Budi.",
        // A clip the recognizer failed on does not restart it.
        "!null",
    ] {
        lab.set("transcript", nothing);
        assert_eq!(hear(), Ok(None), "{nothing}");
    }
    lab.set("transcript", "Simpan.");
    assert_eq!(hear(), Ok(Some("Simpan.".into())), "a known single word");
    fs::remove_file(lab.dir.join("transcript")).unwrap();
    assert!(hear().unwrap_err().contains("dimulai ulang"));
    lab.set("transcript", "Tolong buka kalkulator.");
    assert_eq!(hear(), Ok(Some("Tolong buka kalkulator.".into())));
    assert_eq!(lab.count("speech"), 2);
}

#[test]
fn the_words_decide_how_long_the_silence_must_last() {
    let lab = Lab::ready("silence");
    for (heard, silence) in [
        ("Buka kalkulator.", 600),
        ("buka contoso notes", 600),
        ("simpan", 600),
        ("pakai haiku", 600),
        // More words can follow, or doing it too early would hurt.
        ("ketik halo", 800),
        ("tutup tab", 800),
        ("cari lagu jazz di youtube", 800),
        ("jam berapa sekarang?", 800),
        ("kirim halo ke", 1500),
        ("ke contoso notes saya", 600),
        ("ke contoso notes saya,", 1500),
        ("eh", 1200),
    ] {
        lab.set("transcript", heard);
        assert_eq!(lab.engine.hear(&clip()).1, silence, "{heard}");
    }
}

#[test]
fn each_command_leaves_its_times_and_clips_only_on_request() {
    let lab = Lab::ready("timing");
    let entries = || -> Vec<serde_json::Value> {
        let text = fs::read_to_string(lab.dir.join("timing.jsonl")).unwrap_or_default();
        let lines = text.lines();
        lines
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let speak = |text: &str| {
        lab.set("transcript", text);
        let (hearing, _) = lab.engine.hear(&clip());
        lab.engine
            .heard(&clip(), &hearing, Duration::from_millis(700));
    };
    speak("Cari lagu jazz di YouTube.");
    assert!(!lab.dir.join("clips").exists(), "off by default");
    assert_eq!(lab.say("Cari lagu jazz di YouTube.").unwrap(), "");
    wait_for("the first entry", || entries().len() == 1);
    let entry = &entries()[0];
    assert_eq!(
        (&entry["route"], &entry["result"]),
        (&"local".into(), &"ok".into())
    );
    assert_eq!(entry["endpoint_ms"], 700);
    assert!(entry["stt_ms"].is_u64() && entry["first_act_ms"].is_u64());
    assert!(entry["total_ms"].as_u64().unwrap() >= 700 + entry["command_ms"].as_u64().unwrap());
    assert_eq!(
        lab.count(r#"act "open_url" "https://www.youtube.com/results?search_query=lagu+jazz""#),
        1
    );
    // Typed, and for the agent.
    assert!(lab.say("gagal").is_err());
    wait_for("the second entry", || entries().len() == 2);
    let entry = &entries()[1];
    assert_eq!(
        (&entry["route"], &entry["result"]),
        (&"agent".into(), &"failed".into())
    );
    assert!(entry["endpoint_ms"].is_null());

    let clips = || fs::read_dir(lab.dir.join("clips")).map_or(0, Iterator::count);
    assert!(lab.say("Simpan rekaman suara.").unwrap().contains("clips"));
    speak("Halo Lucius");
    assert_eq!(clips(), 2, "a clip and its transcript");
    assert!(lab.say("stop simpan rekaman suara").is_ok());
    speak("Halo Lucius");
    assert_eq!(clips(), 2);
    for _ in 0..2 {
        assert!(lab.say("hapus rekaman suara").is_ok());
        assert_eq!(clips(), 0);
    }
}

#[test]
fn only_the_name_or_a_stop_word_barges_in() {
    let lab = Lab::ready("barge");
    lab.set("transcript", "stop");
    assert_eq!(lab.engine.interrupt(&clip()), None, "nothing runs");
    let busy = lab.busy();
    // A recognizer that died is started again.
    fs::remove_file(lab.dir.join("transcript")).unwrap();
    assert_eq!(lab.engine.interrupt(&clip()), None);
    wait_for("the recognizer", || lab.count("speech") == 2);
    for heard in ["buka youtube", "Lucius, oke"] {
        lab.set("transcript", heard);
        assert_eq!(lab.engine.interrupt(&clip()), None, "{heard}");
    }
    assert!(!busy.is_finished());
    lab.set("transcript", "Lucius, buka kalkulator.");
    assert_eq!(
        lab.engine.interrupt(&clip()).as_deref(),
        Some("buka kalkulator.")
    );
    assert_eq!(busy.join().unwrap().unwrap_err(), "Cancelled.");
}

#[test]
fn claude_stays_open_between_commands() {
    let lab = Lab::new("claude");
    lab.set("agent", "claude");
    lab.engine.start();
    // Ready before the first command.
    wait_for("claude", || lab.count("claude start") == 1);
    let args = fs::read_to_string(lab.dir.join("claude_args")).unwrap();
    for part in [
        "--strict-mcp-config",
        "--tools\n\n",
        "--setting-sources\nlocal",
        "--permission-mode\ndefault",
        "--model\nsonnet",
    ] {
        assert!(args.contains(part), "{part}");
    }
    // The same rules as in the workspace, default browser included.
    let rules = fs::read_to_string(lab.dir.join("workspace/CLAUDE.md")).unwrap();
    assert!(args.contains(&rules));
    wait_for("the relay", || lab.count("claude relay") == 1);
    assert_eq!(lab.say("putar lagu apa saja").unwrap(), "");
    assert!(lab.saw(|p| p.stage.as_deref() == Some("observing")));
    assert_eq!(
        lab.say("jam berapa sekarang?").unwrap(),
        "Jam dua.\n\nSudah malam."
    );
    assert_eq!(lab.say("cari budi").unwrap_err(), "Budi tidak ada.");
    assert_eq!(lab.count("claude start"), 1);
    // Only a command about the screen brings the screen along.
    assert_eq!(lab.count("claude got the screen"), 0);
    // DeskDive has seen the desktop anyway, so an app opens without a turn that only looks.
    assert_eq!(lab.count("ready"), 3);
    // A box that an answer drew goes away before the next request, once.
    assert_eq!(lab.say("di mana tombol simpan?").unwrap(), "Di kanan atas.");
    assert_eq!(lab.count("claude got the screen"), 1);
    assert_eq!(lab.count("run hapus anotasi"), 0);
    for _ in 0..2 {
        assert_eq!(lab.say("putar lagu apa saja").unwrap(), "");
        assert_eq!(lab.count("run hapus anotasi"), 1);
    }
    // DeskDive's own phrases need no agent.
    assert_eq!(lab.say("buka kalkulator").unwrap(), "");
    assert_eq!(lab.count("claude buka kalkulator"), 0);

    // Cancel ends the process and stops the session. A new one is ready soon.
    let engine = lab.engine.clone();
    let busy = thread::spawn(move || engine.send("tunggu lama"));
    wait_for("the long command", || lab.count("claude tunggu lama") == 1);
    lab.engine.cancel();
    assert_eq!(busy.join().unwrap().unwrap_err(), "Cancelled.");
    assert_eq!(lab.count("session stop"), 1);
    wait_for("a new claude", || lab.count("claude start") == 2);

    // After a tool call the command must not run twice. Before one, `lucius run` takes over.
    let error = lab.say("mati di tengah").unwrap_err();
    assert!(
        error.contains("code 1") && error.contains("Periksa hasilnya"),
        "{error}"
    );
    assert_eq!(lab.count("run mati di tengah"), 0);
    assert_eq!(lab.say("mati awal").unwrap(), "");
    assert_eq!(lab.count("run mati awal"), 1);
    lab.set("mcp_failed", "");
    assert_eq!(lab.say("tanpa alat apa pun").unwrap(), "");
    assert_eq!(lab.count("run tanpa alat apa pun"), 1);
    wait_for("the logged cause", || {
        fs::read_to_string(lab.dir.join("timing.jsonl"))
            .is_ok_and(|log| log.contains("claude not used: lucius MCP not connected"))
    });
}

#[test]
fn a_model_switch_restarts_claude_and_is_kept() {
    let lab = Lab::new("model");
    let workspace = lab.dir.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let opencode = workspace.join("opencode.json");
    let custom = r#"{"model":"custom/user-choice"}"#;
    fs::write(&opencode, custom).unwrap();
    lab.engine.start();
    wait_for("ready", || lab.saw(|p| p.stage.as_deref() == Some("ready")));
    // It also selects Claude when another agent was in use.
    lab.set("agent", "agy");
    assert_eq!(
        lab.say("Pakai Haiku.").unwrap(),
        "Sekarang pakai Claude haiku."
    );
    assert_eq!(lab.count("session select claude"), 1);
    lab.set("agent", "claude");
    let args = || fs::read_to_string(lab.dir.join("claude_args")).unwrap_or_default();
    wait_for("haiku", || args().contains("--model\nhaiku"));
    assert_eq!(
        lab.say("model opus").unwrap(),
        "Sekarang pakai Claude opus."
    );
    wait_for("opus", || args().contains("--model\nopus"));
    assert_eq!(lab.count("session select claude"), 1);
    assert_eq!(lab.count("claude model opus"), 0);
    // The next start reads it, and `lucius run` finds it in the workspace settings.
    let kept = || fs::read_to_string(workspace.join("model"));
    assert_eq!(kept().unwrap(), "opus");
    let settings = fs::read_to_string(workspace.join(".claude/settings.local.json")).unwrap();
    assert!(settings.contains(r#""model": "opus""#));
    // Back to the user's own setting, also when nothing was picked.
    for _ in 0..2 {
        assert!(lab.say("model default").is_ok());
        assert!(kept().is_err());
    }
    wait_for("sonnet", || args().contains("--model\nsonnet"));
    let kept = fs::read_to_string(opencode).unwrap();
    assert!(kept.contains(r#""model":"custom/user-choice""#), "{kept}");
    assert!(kept.contains(r#""*":"deny","lucius_*":"allow""#), "{kept}");
}

#[test]
fn claude_restarts_before_its_context_grows_too_long() {
    let lab = Lab::new("context");
    lab.set("agent", "claude");
    lab.engine.start();
    wait_for("claude", || lab.count("claude start") == 1);
    for _ in 0..16 {
        assert_eq!(lab.say("putar lagu apa saja").unwrap(), "");
    }
    assert_eq!(lab.count("claude start"), 2);
}

#[test]
fn the_picked_agent_is_kept_for_the_next_start() {
    let lab = Lab::new("keep-agent");
    fs::write(lab.dir.join("picked-agent"), "claude").unwrap();
    lab.set("agent", "agy");
    lab.engine.start();
    wait_for("ready", || lab.saw(|p| p.stage.as_deref() == Some("ready")));
    assert_eq!(lab.count("session select claude"), 1);
    lab.say("pakai codex").unwrap();
    assert_eq!(
        fs::read_to_string(lab.dir.join("picked-agent")).unwrap(),
        "codex"
    );
}
