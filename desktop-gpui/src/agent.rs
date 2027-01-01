//! One Claude Code process that stays open between commands, so a command costs no process start
//! and the next one knows what came before. Its only tools are those of `lucius mcp`.
//!
//! The widget runs that server itself and relays it, as the Claude Agent SDK does with a server
//! in its own process. So a command about the screen can bring the screen along, from the same
//! client that later acts on it. That saves the model turn that would only ask for it.
use crate::process::{self, SharedChild};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Write},
    path::Path,
    process::{ChildStdin, Stdio},
    sync::{Arc, LazyLock, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

/// Every command stays in the context, screenshots included, and makes the next one slower.
const COMMANDS: u32 = 15;
/// DeskDive forgets an MCP client after 15 minutes, and old context rarely helps by then.
const IDLE: Duration = Duration::from_secs(10 * 60);

const LOOK: Duration = Duration::from_secs(4);
/// The JSON-RPC ID of the widget's own call. Claude Code only uses numbers.
const OWN: &str = "widget";
/// Like `OWN`, for a call whose answer nobody reads.
const READY: &str = "ready";

/// Only words that name the screen or something on it. Anything else, such as talk that the open
/// microphone picks up, must not send the screen to the model.
fn needs_screen(text: &str) -> bool {
    static SCREEN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\b(?:layar|screen|klik|click|tombol|button|jendela|scroll|gulir)(?:nya)?\b|\bapa\s+(?:nih|ini)\b|\borang\s+(?:ini|seperti ini|kayak gini)\b",
        )
        .expect("a valid pattern")
    });
    // These also come up in plain talk, so they need a pointing word, a question or a verb.
    static NOUN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b(?:menu|halaman|foto|gambar|video|postingan|akun)(?:nya)?\b")
            .expect("a valid pattern")
    });
    static POINTED: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\b(?:menu|halaman|foto|gambar|video|postingan|akun)nya\b|\b(?:ini|itu|apa|siapa|this|that|what|who|buka|tutup|lihat|liat|cek|baca|pilih|tekan|putar|play|open|like|simpan|hapus)\b",
        )
        .expect("a valid pattern")
    });
    SCREEN.is_match(text) || NOUN.is_match(text) && POINTED.is_match(text)
}

fn send(pipe: &Mutex<ChildStdin>, message: &Value) -> io::Result<()> {
    writeln!(pipe.lock().unwrap(), "{message}")
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// It failed before it used any tool, so another way may still run the command. Holds a short
    /// reason without anything said or seen.
    Unused(String),
    /// It failed after it may have changed something.
    Midway(String),
}

impl Failure {
    fn after(acted: bool, why: String) -> Self {
        if acted {
            Self::Midway(why)
        } else {
            Self::Unused(why)
        }
    }
}

/// Why a `result` frame is no answer, without its text.
fn result_reason(frame: &Value) -> String {
    let subtype = frame["subtype"].as_str().unwrap_or("unknown");
    format!("result {subtype}, is_error {}", frame["is_error"] == true)
}

pub struct Agent {
    pub child: SharedChild,
    server: SharedChild,
    stdin: Arc<Mutex<ChildStdin>>,
    server_stdin: Arc<Mutex<ChildStdin>>,
    frames: mpsc::Receiver<Value>,
    screens: mpsc::Receiver<Value>,
    used: u32,
    last: Instant,
}

impl Agent {
    /// `workspace` holds the lean settings, which are the only ones it loads.
    pub fn start(
        claude: &Path,
        lucius: &Path,
        config: &Path,
        workspace: &Path,
        model: Option<&str>,
        rules: &str,
    ) -> io::Result<Self> {
        let servers = json!({ "mcpServers": { "lucius": { "type": "sdk", "name": "lucius" } } });
        let mut command = process::command(claude);
        command
            .args(["-p", "--verbose"])
            .args(["--input-format", "stream-json"])
            .args(["--output-format", "stream-json"])
            .args(["--strict-mcp-config", "--mcp-config", &servers.to_string()])
            .args(["--tools", ""])
            .args(["--setting-sources", "local"])
            .args(["--permission-mode", "default"])
            .args(["--disable-slash-commands", "--no-session-persistence"])
            .args(["--system-prompt", rules])
            .current_dir(workspace)
            // Set when the widget itself was started from Claude Code.
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(model) = model {
            command.args(["--model", model]);
        }
        let mut server = process::command(lucius)
            .args(["mcp", "--config"])
            .arg(config)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let _ = server.kill();
                return Err(error);
            }
        };
        let no_pipes = || io::Error::other("no pipes");
        let stdin = Arc::new(Mutex::new(child.stdin.take().ok_or_else(no_pipes)?));
        let stdout = child.stdout.take().ok_or_else(no_pipes)?;
        let server_stdin = Arc::new(Mutex::new(server.stdin.take().ok_or_else(no_pipes)?));
        let server_stdout = server.stdout.take().ok_or_else(no_pipes)?;
        let child = Arc::new(Mutex::new(child));
        let server = Arc::new(Mutex::new(server));

        // Which control request each forwarded JSON-RPC call came from.
        let calls = Arc::new(Mutex::new(HashMap::<String, Value>::new()));
        let (send_frame, frames) = mpsc::channel();
        let (send_screen, screens) = mpsc::channel();
        thread::spawn({
            let (stdin, child, calls) = (stdin.clone(), child.clone(), calls.clone());
            move || {
                for message in json_lines(server_stdout) {
                    if message["id"] == OWN {
                        let _ = send_screen.send(message);
                    } else if let Some(request) =
                        calls.lock().unwrap().remove(&message["id"].to_string())
                    {
                        let _ = send(&stdin, &relayed(request, message));
                    }
                }
                // Without its server a tool call would never be answered.
                process::kill(&child);
            }
        });
        thread::spawn({
            let (stdin, server, server_stdin) =
                (stdin.clone(), server.clone(), server_stdin.clone());
            move || {
                for mut frame in json_lines(stdout) {
                    if frame["type"] == "control_request" {
                        let request = frame["request_id"].take();
                        let message = frame["request"]["message"].take();
                        if !message.is_object() {
                            // Only the MCP relay is offered, never hooks or permission prompts.
                            let _ = send(
                                &stdin,
                                &json!({ "type": "control_response", "response": {
                                    "subtype": "error", "request_id": request,
                                    "error": "unsupported"
                                } }),
                            );
                            continue;
                        }
                        if message["id"].is_null() {
                            // A notification has no answer, but its envelope wants one.
                            let done = json!({ "jsonrpc": "2.0", "id": 0, "result": {} });
                            let _ = send(&stdin, &relayed(request, done));
                        } else {
                            let id = message["id"].to_string();
                            calls.lock().unwrap().insert(id, request);
                        }
                        let _ = send(&server_stdin, &message);
                    } else if send_frame.send(frame).is_err() {
                        break;
                    }
                }
                process::kill(&server);
            }
        });
        send(
            &stdin,
            &json!({ "type": "control_request", "request_id": OWN,
                "request": { "subtype": "initialize", "hooks": null } }),
        )?;
        Ok(Self {
            child,
            server,
            stdin,
            server_stdin,
            frames,
            screens,
            used: 0,
            last: Instant::now(),
        })
    }

    pub fn unused(&self) -> bool {
        self.used == 0
    }

    pub fn alive(&self) -> bool {
        matches!(self.child.lock().unwrap().try_wait(), Ok(None))
    }

    /// Fit for one more command.
    pub fn fresh(&self) -> bool {
        self.used < COMMANDS && (self.unused() || self.last.elapsed() < IDLE) && self.alive()
    }

    /// What `desktop_observe` shows right now, as parts of a user message.
    fn look(&self) -> Option<Vec<Value>> {
        // An answer that came too late belongs to an earlier command.
        while self.screens.try_recv().is_ok() {}
        let call = json!({ "jsonrpc": "2.0", "id": OWN, "method": "tools/call", "params": {
            "name": "desktop_observe",
            "arguments": { "elements": true, "max_size": [768, 480] }
        } });
        send(&self.server_stdin, &call).ok()?;
        let mut reply = self.screens.recv_timeout(LOOK).ok()?;
        let Value::Array(content) = reply["result"]["content"].take() else {
            return None;
        };
        let mut parts =
            vec![json!({ "type": "text", "text": "Result of desktop_observe, taken just now:" })];
        parts.extend(content.into_iter().map(|part| {
            if part["type"] == "image" {
                json!({ "type": "image", "source": { "type": "base64",
                    "media_type": part["mimeType"], "data": part["data"] } })
            } else {
                part
            }
        }));
        Some(parts)
    }

    /// DeskDive acts only after an observation, so take one while the model thinks. The model does
    /// not get it, but can open an app or a page without a turn that only looks.
    fn get_ready(&self) {
        let call = json!({ "jsonrpc": "2.0", "id": READY, "method": "tools/call", "params": {
            "name": "desktop_observe", "arguments": { "max_size": [480, 300] }
        } });
        let _ = send(&self.server_stdin, &call);
    }

    /// Blocks until the answer is complete. Kill `child` to end it early.
    pub fn ask(&mut self, text: &str, mut on_tool: impl FnMut(&str)) -> Result<String, Failure> {
        self.used += 1;
        self.last = Instant::now();
        let mut content = vec![json!({ "type": "text", "text": text })];
        if needs_screen(text) {
            on_tool("desktop_observe");
            content.extend(self.look().into_iter().flatten());
        } else {
            self.get_ready();
        }
        let clock = format!("(Local time: {})", crate::log::clock());
        content.push(json!({ "type": "text", "text": clock }));
        let message = json!({
            "type": "user", "message": { "role": "user", "content": content }
        });
        send(&self.stdin, &message)
            .map_err(|e| Failure::Unused(format!("could not write to claude: {}", e.kind())))?;
        let mut acted = false;
        loop {
            let Ok(mut frame) = self.frames.recv() else {
                let why = process::wait(&self.child, Duration::from_secs(1)).map_or_else(
                    || "claude closed its output".to_owned(),
                    |code| format!("claude exited with code {code}"),
                );
                return Err(Failure::after(acted, why));
            };
            match frame["type"].as_str() {
                // Without its server it has no tools and could only talk.
                Some("system") if frame["subtype"] == "init" => {
                    if frame["mcp_servers"][0]["status"] != "connected" {
                        let why = "lucius MCP not connected".to_owned();
                        return Err(Failure::after(acted, why));
                    }
                }
                Some("assistant") => {
                    let parts = frame["message"]["content"].as_array();
                    for part in parts.into_iter().flatten() {
                        if part["type"] == "tool_use" {
                            acted = true;
                            on_tool(part["name"].as_str().unwrap_or_default());
                        }
                    }
                }
                Some("result") => {
                    self.last = Instant::now();
                    return match frame["result"].take() {
                        Value::String(text)
                            if frame["is_error"] != true && frame["subtype"] == "success" =>
                        {
                            Ok(text)
                        }
                        _ => Err(Failure::after(acted, result_reason(&frame))),
                    };
                }
                _ => {}
            }
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        process::kill(&self.child);
        process::kill(&self.server);
    }
}

fn json_lines(pipe: impl io::Read) -> impl Iterator<Item = Value> {
    BufReader::new(pipe)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str(&line).ok())
}

/// The answer to a control request that carried an MCP message.
fn relayed(request: Value, message: Value) -> Value {
    json!({ "type": "control_response", "response": {
        "subtype": "success", "request_id": request, "response": { "mcp_response": message }
    } })
}

#[cfg(test)]
mod tests {
    use super::{Failure, needs_screen, result_reason};
    use serde_json::json;

    #[test]
    fn a_failure_names_its_cause_but_not_the_answer() {
        let frame = json!({ "subtype": "error_during_execution", "is_error": true, "result": "x" });
        let why = result_reason(&frame);
        assert_eq!(why, "result error_during_execution, is_error true");
        assert_eq!(Failure::after(true, why.clone()), Failure::Midway(why));
    }

    #[test]
    fn only_words_about_the_screen_bring_it_along() {
        for text in [
            "Apa yang ada di layar?",
            "klik tombol simpan",
            "Scroll ke bawah dikit",
            "buka menunya",
            "what does this button do",
            "foto apa nih di merapi uncover?",
            "Kamu suka nggak orang seperti ini?",
            "siapa di video itu",
            "buka halaman kedua",
        ] {
            assert!(needs_screen(text), "{text}");
        }
        for text in [
            "jam berapa sekarang?",
            "nanti malam kita makan apa",
            "buka spotify",
            "menurut kamu gimana",
            "nanti kita nonton video",
            "aku lupa password akun",
            "",
        ] {
            assert!(!needs_screen(text), "{text}");
        }
    }
}
