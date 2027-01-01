//! Stands in for `lucius.exe` and for the speech Python in tests/engine.rs and in smoke runs.
//! Its state lives in files beside `--config` (or beside the speech script).
use serde_json::{Value, json};
use std::{
    fs,
    io::{Write, stdin},
    path::{Path, PathBuf},
    process::exit,
    thread::sleep,
    time::Duration,
};

struct Dir(PathBuf);

impl Dir {
    fn read(&self, name: &str, default: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap_or_else(|_| default.into())
    }
    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }
    fn exists(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }
    fn log(&self, line: &str) {
        let mut log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.0.join("log"))
            .unwrap();
        log.write_all(format!("{line}\n").as_bytes()).unwrap();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let after = |flag: &str| {
        let at = args.iter().position(|arg| arg == flag).expect(flag);
        args[at + 1].clone()
    };
    if args[0] == "-p" {
        return claude(&args, &after("--mcp-config"));
    }
    let beside = |file: String| Dir(Path::new(&file).parent().unwrap().to_owned());
    if args[0] == "-I" {
        return speech(&beside(args[1].clone()));
    }
    let dir = beside(after("--config"));
    let ms = |ms| sleep(Duration::from_millis(ms));
    match (args[0].as_str(), args[1].as_str()) {
        ("daemon", "status") => {
            if let Ok(code) = dir.read("status_code", "").parse() {
                exit(code);
            }
            if !dir.exists("running") {
                exit(4);
            }
            println!(
                "{}",
                json!({ "status": {
                    "settings": { "mode": "standard" },
                    "session": { "state": dir.read("state", "ready") },
                    "shell": { "selected": dir.read("agent", "agy"), "phase": dir.read("phase", "idle") }
                } })
            );
        }
        ("daemon", "run") => {
            let env = |name| std::env::var(name).unwrap_or_default();
            dir.log(&format!(
                "daemon run {} {}",
                env("LUCIUS_WIDGET"),
                env("LUCIUS_AGY_MODEL")
            ));
            if dir.exists("crash") {
                eprintln!("Lucius: Config is broken.");
                exit(3);
            }
            dir.write("running", "");
            while dir.exists("running") {
                ms(20);
            }
        }
        ("daemon", "stop") => {
            dir.log("daemon stop");
            let _ = fs::remove_file(dir.0.join("running"));
        }
        ("session", action) => {
            dir.log(&args[..args.len() - 2].join(" "));
            match action {
                "stop" => {
                    ms(120);
                    dir.write("state", "terminated");
                    dir.write("phase", "idle");
                }
                "resume" => dir.write("state", "ready"),
                _ => {}
            }
        }
        ("run", "--text-only") => {
            let prompt = after("--prompt");
            dir.log(&format!("run {prompt}"));
            dir.write("phase", "prompting");
            if prompt == "tunggu lama" {
                ms(60_000);
            }
            ms(150);
            dir.write("phase", "idle");
            let runs = dir.read("log", "").matches("run buka goyah").count();
            match prompt.as_str() {
                "buka goyah" if runs == 1 => {
                    eprintln!("Lucius: The command did not finish.");
                    exit(1);
                }
                "gagal" => {
                    eprintln!("Lucius: Command failed");
                    eprintln!("Overlay hidden; trusted confirmation unavailable");
                    exit(1);
                }
                "senyap" => {
                    eprintln!("Overlay hidden; trusted confirmation unavailable");
                    exit(1);
                }
                "buka whatsapp terus kirim" => {
                    eprintln!("Lucius: The command did not finish.");
                    exit(1);
                }
                "cara bikin asisten?" => {
                    println!("Pertama, rekam suara.\n\nKedua, kirim ke model.");
                }
                "diam" => eprintln!("Applied without verification"),
                "Halo Lucius" => println!("Halo juga dari DeskDive!"),
                "buka kalkulator" => println!("Application opened"),
                _ => println!("OK"),
            }
        }
        ("mcp", _) => mcp(&dir),
        other => panic!("unexpected {other:?}"),
    }
}

fn mcp(dir: &Dir) {
    for line in stdin().lines().map_while(Result::ok) {
        let call: Value = serde_json::from_str(&line).unwrap();
        if call["id"].is_null() {
            continue;
        }
        if call["id"] == "ready" {
            dir.log("ready");
        }
        let params = &call["params"];
        let mut body = json!({});
        if params["name"] == "desktop_observe" {
            let title = dir.read("title", "@kopi susu - Discord");
            let app = dir.read("app", "Discord.exe");
            body = json!({ "active_window": { "app": app, "title": title } });
        } else if params["name"] == "desktop_act" {
            let arguments = &params["arguments"];
            let native = &arguments["update"]["semantic_action"];
            if native.is_object() {
                dir.log(&format!("act {} {}", native["intent"], native["target"]));
                body = json!({ "status": "verified" });
            } else {
                dir.log(&format!("act {}", arguments["action"]));
            }
        }
        println!(
            "{}",
            json!({ "id": call["id"], "result": {
                "content": [{ "type": "text", "text": body.to_string() }]
            } })
        );
    }
}

/// Claude Code with `lucius mcp` as its server, relayed by the widget.
fn claude(args: &[String], servers: &str) {
    let servers: Value = serde_json::from_str(servers).unwrap();
    assert_eq!(servers["mcpServers"]["lucius"]["type"], "sdk");
    // It runs in the workspace, which lies in the test's folder.
    let workspace = std::env::current_dir().unwrap();
    let dir = Dir(workspace.parent().unwrap().to_owned());
    dir.log("claude start");
    dir.write("claude_args", &args.join("\n"));
    let say = |frame: Value| println!("{frame}");
    for line in stdin().lines().map_while(Result::ok) {
        let message: Value = serde_json::from_str(&line).unwrap();
        if message["type"] == "control_request" {
            assert_eq!(message["request"]["subtype"], "initialize");
            // One call through the relay, whose answer comes back as a control response.
            say(
                json!({ "type": "control_request", "request_id": "r1", "request": {
                "subtype": "mcp_message", "server_name": "lucius", "message": {
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": "desktop_observe", "arguments": {} } } } }),
            );
            continue;
        }
        if message["type"] == "control_response" {
            let response = &message["response"];
            assert_eq!(response["request_id"], "r1");
            assert_eq!(response["response"]["mcp_response"]["id"], 1);
            dir.log("claude relay");
            continue;
        }
        let content = message["message"]["content"].as_array().unwrap();
        let text = content[0]["text"].as_str().unwrap();
        assert!(
            content.last().unwrap()["text"]
                .as_str()
                .unwrap()
                .contains("Local time")
        );
        if content.len() > 2 {
            assert!(
                content[2]["text"]
                    .as_str()
                    .unwrap()
                    .contains("active_window")
            );
            dir.log("claude got the screen");
        }
        dir.log(&format!("claude {text}"));
        let status = if dir.exists("mcp_failed") {
            "failed"
        } else {
            "connected"
        };
        say(json!({ "type": "system", "subtype": "init",
            "mcp_servers": [{ "name": "lucius", "status": status }] }));
        if text == "mati awal" {
            exit(1);
        }
        let tool = if text == "di mana tombol simpan?" {
            "mcp__lucius__overlay_annotate"
        } else {
            "mcp__lucius__desktop_observe"
        };
        say(json!({ "type": "assistant", "message": { "content": [
            { "type": "tool_use", "name": tool }
        ] } }));
        match text {
            "mati di tengah" => exit(1),
            "tunggu lama" => sleep(Duration::from_secs(60)),
            _ => {}
        }
        let reply = match text {
            "jam berapa sekarang?" => "Jam dua.\n\nSudah malam.",
            "di mana tombol simpan?" => "Di kanan atas.",
            "cari budi" => "GAGAL: Budi tidak ada.",
            _ => "OK",
        };
        say(json!({ "type": "result", "subtype": "success", "is_error": false, "result": reply }));
    }
}

/// Answers every clip with the `transcript` file, or dies when there is none.
fn speech(dir: &Dir) {
    dir.log("speech");
    println!("ready");
    for line in stdin().lines().map_while(Result::ok) {
        assert!(line.starts_with("UklGR"), "not a base64 WAV");
        if !dir.exists("transcript") {
            exit(1);
        }
        let text = dir.read("transcript", "");
        if text == "!null" {
            // A library's chatter, then a clip it failed on.
            println!("loading\nnull");
        } else {
            println!("{}", json!(text));
        }
    }
}
