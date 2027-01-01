//! Drives the `lucius` binary: daemon lifecycle, one command at a time, cancel and status.
//! Every method blocks, so call them off the UI thread.
use crate::{
    agent::{Agent, Failure},
    apps::{self, StartApp},
    audio::SILENCE,
    command::{
        Clips, account_search, agent_switch, app_command, browser_request, clips_switch,
        command_text, go_command, interruption, model_switch, site, trails_off, unfinished,
        verdict, web_search, without_fillers,
    },
    log::{self, Voice},
    process::{self, SharedChild, collect, collected},
    recipes::{self, Edit, Recipe, Transport},
    speech::Speech,
};
use serde_json::{Map, Value, json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{ChildStdin, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// Rules every agent CLI gets. The files in the workspace and the agy prompt share this text.
const RULES: &str = include_str!("rules.md");
/// The user's word list as it is before the first edit. desktop/speech.py reads it.
const WORDS: &str = "# Nama yang sering salah dengar. Satu baris satu nama:
#   Nama yang benar = salah dengar 1, salah dengar 2
# Nama membantu pengenal suara. Bentuk salah dengar hanya diganti persis seperti tertulis, dan hanya
# sesudah kata seperti buka, tutup, ke, di, pakai, cari atau chat. Perubahan langsung dipakai.
Claude Code = cloud code, cloud coden, cloud kode, cloud koden, klod kod, claude coden
";
/// The silence in milliseconds that ends a command nothing can follow, any other sentence, and one
/// that stops in the middle.
const QUICK: u64 = 600;
const USUAL: u64 = 800;
const THINKING: u64 = 1500;
/// How long after a scroll a bare "lagi" still means it.
const AGAIN: Duration = Duration::from_secs(30);
const LONG: Duration = Duration::from_secs(24 * 60 * 60);
/// Failed status checks in a row before a daemon that worked counts as gone.
const MISSES: u32 = 3;
/// The phrase in desktop/lucius.toml that removes the boxes an agent drew on the screen.
const CLEAR_BOXES: &str = "hapus anotasi";
/// How long a box stays after the answer that it belongs to.
const BOX_TIME: Duration = Duration::from_secs(20);
/// Such a daemon runs agents in its own folder, without the lean settings and the rules.
const FOREIGN_DAEMON: &str = "Lucius lain sedang berjalan di latar, jadi perintah ini tidak dijalankan. Tutup Lucius yang lain atau restart komputer, lalu coba lagi.";

pub struct Paths {
    pub root: PathBuf,
    pub binary: PathBuf,
    pub config: PathBuf,
    /// Working directory of the daemon and its agents.
    pub workspace: PathBuf,
    pub python: PathBuf,
    pub speech_script: PathBuf,
    /// The user's Claude Code settings, read to learn which plugins to switch off.
    pub claude_settings: PathBuf,
}

impl Paths {
    pub fn discover(mut args: impl Iterator<Item = String>) -> io::Result<Self> {
        let exe = env::current_exe()?;
        let root = exe
            .ancestors()
            .find(|dir| dir.join("desktop/speech.py").exists())
            .unwrap_or(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/..")))
            .to_owned();
        let binary = env::var_os("LUCIUS_BIN").map(PathBuf::from).or_else(|| {
            ["", "target/release", "target/debug"]
                .iter()
                .map(|dir| root.join(dir).join("lucius.exe"))
                .find(|path| path.exists())
        });
        let config = args
            .find(|arg| arg == "--config")
            .and_then(|_| args.next())
            .map(PathBuf::from)
            .or_else(|| env::var_os("LUCIUS_CONFIG").map(PathBuf::from))
            .unwrap_or_else(|| root.join("desktop/lucius.toml"));
        let folder = |name: &str| {
            env::var_os(name)
                .map(PathBuf::from)
                .ok_or_else(|| io::Error::other(format!("{name} is not set.")))
        };
        let claude = match env::var_os("CLAUDE_CONFIG_DIR") {
            Some(dir) => PathBuf::from(dir),
            None => folder("USERPROFILE")?.join(".claude"),
        };
        Ok(Self {
            binary: binary.unwrap_or_else(|| "lucius.exe".into()),
            config: std::path::absolute(config)?,
            workspace: folder("APPDATA")?.join("lucius").join("workspace"),
            python: root.join("target/speech/Scripts/python.exe"),
            speech_script: root.join("desktop/speech.py"),
            claude_settings: claude.join("settings.json"),
            root,
        })
    }
}

impl Paths {
    /// Lucius's own folder, which holds the workspace.
    fn data(&self) -> &Path {
        self.workspace.parent().unwrap_or(&self.workspace)
    }

    /// Microphone clips are saved only while this file exists.
    fn save_clips(&self) -> PathBuf {
        self.data().join("save-clips")
    }

    fn clips(&self) -> PathBuf {
        self.data().join("clips")
    }
}

/// The model the user picked in the widget, kept in the workspace.
fn chosen_model(paths: &Paths) -> PathBuf {
    paths.workspace.join("model")
}

/// The model picked in the widget, or else the one in the user's Claude Code settings.
fn claude_model(paths: &Paths) -> Option<String> {
    fs::read_to_string(chosen_model(paths)).ok().or_else(|| {
        let settings = fs::read(&paths.claude_settings).ok()?;
        let settings: Value = serde_json::from_slice(&settings).ok()?;
        Some(settings["model"].as_str()?.to_owned())
    })
}

/// Screen text and overheard speech reach the agent, so OpenCode gets the desktop tools and no
/// shell, file or web tool of its own. That is written on every start, so nothing can undo it for
/// the next one. Other settings in the file are kept.
fn write_opencode_config(file: &Path) -> io::Result<()> {
    let mut config: Map<String, Value> = fs::read(file)
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default();
    // A model in opencode.jsonc beside it must not be overridden.
    if !file.with_extension("jsonc").try_exists()? {
        config
            .entry("model")
            .or_insert_with(|| "opencode/deepseek-v4.1-flash-free".into());
    }
    config.insert(
        "permission".into(),
        // The last match wins, and "*" sorts first.
        json!({ "*": "deny", "lucius_*": "allow" }),
    );
    fs::write(file, Value::Object(config).to_string())
}

/// The rules, and which browser "browser" means on this PC.
fn workspace_rules(browser: Option<&str>) -> String {
    match browser {
        Some(exe) => format!(
            "{}\n\nThe default browser is {exe}. \"Browser\" without a name means that one: focus or launch it, never another browser.\n",
            RULES.trim_end()
        ),
        None => RULES.to_owned(),
    }
}

/// Writes the agent rules and the lean Claude Code settings into the workspace.
///
/// Claude Code loads every user plugin, hook and skill on each command. In Lucius's own folder
/// that tripled tokens (58k to 19k) and doubled start time, so only the desktop tools stay.
/// Claude Code, Codex and Gemini read their rules from the working directory. agy takes the
/// env prompt.
fn prepare_workspace(paths: &Paths) -> io::Result<()> {
    let settings: Value = fs::read(&paths.claude_settings)
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default();
    let plugins: Map<String, Value> = settings["enabledPlugins"]
        .as_object()
        .into_iter()
        .flat_map(|plugins| plugins.keys())
        .map(|name| (name.clone(), json!(false)))
        .collect();
    let mut lean = json!({
        "disableAllHooks": true,
        "effortLevel": "low",
        "enabledPlugins": plugins,
        // The user's own settings may bypass permission checks.
        "permissions": {
            "defaultMode": "default",
            "allow": ["mcp__lucius"],
            "deny": [
                "Skill", "Agent", "Workflow", "Bash", "PowerShell", "Edit", "Write",
                "NotebookEdit", "WebSearch", "WebFetch"
            ]
        }
    });
    if let Some(model) = claude_model(paths) {
        lean["model"] = model.into();
    }
    let claude = paths.workspace.join(".claude");
    fs::create_dir_all(&claude)?;
    fs::write(claude.join("settings.local.json"), format!("{lean:#}"))?;
    let rules = workspace_rules(apps::default_browser_exe().as_deref());
    for name in ["CLAUDE.md", "AGENTS.md", "GEMINI.md"] {
        fs::write(paths.workspace.join(name), &rules)?;
    }
    write_opencode_config(&paths.workspace.join("opencode.json"))?;
    let words = paths.data().join("words.txt");
    if !words.exists() {
        fs::write(words, WORDS)?;
    }
    Ok(())
}

/// What changed, for the UI. Unset fields did not change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub stage: Option<String>,
    pub agent: Option<String>,
    pub mode: Option<String>,
    /// The command as typed or heard.
    pub said: Option<String>,
    pub error: Option<String>,
}

/// The answer to a question, empty for a command that was carried out, or why it failed.
type Reply = Result<String, String>;

struct Turn {
    reply: mpsc::Sender<Reply>,
    cancelled: AtomicBool,
    child: Mutex<Option<SharedChild>>,
    started: Instant,
    /// Whether an agent got the command.
    asked: AtomicBool,
    /// When the first desktop tool of any kind was called, and the first one that acts.
    tool: OnceLock<Duration>,
    act: OnceLock<Duration>,
    /// Every tool call and when it came, to see where a slow command spends its time.
    steps: Mutex<Vec<(String, u64)>>,
    /// Why something went wrong or ended early, for the timing log only.
    notes: Mutex<Vec<String>>,
}

impl Turn {
    fn note(&self, why: String) {
        self.notes.lock().unwrap().push(why);
    }

    fn called(&self, tool: &str) {
        let at = self.started.elapsed();
        let name = tool.rsplit("__").next().unwrap_or(tool).to_owned();
        self.steps
            .lock()
            .unwrap()
            .push((name, at.as_millis() as u64));
        let _ = self.tool.set(at);
        if tool.ends_with("desktop_act") {
            let _ = self.act.set(self.started.elapsed());
        }
    }
}

/// What the recognizer made of a clip.
pub struct Hearing {
    /// The command. `Ok(None)` when the clip holds no words, or only a stop word, fillers or a stray
    /// word. An error means the recognizer is gone.
    pub command: Result<Option<String>, String>,
    /// Every word of it.
    said: String,
    stt: Duration,
}

#[derive(Default)]
struct State {
    ready: bool,
    closed: bool,
    misses: u32,
    /// Only a daemon this widget started. It is the only one the widget may stop.
    daemon: Option<SharedChild>,
    turn: Option<Arc<Turn>>,
}

/// A command that needs no agent.
enum Job {
    Edit(Edit),
    Open(StartApp),
    /// An open window to bring to the front, and its app in case that fails.
    Focus(String, StartApp),
    /// The app's windows.
    Close(Vec<String>),
    /// The address of a web search.
    Search(String),
}

enum Status {
    Live(Value),
    /// No daemon answers.
    Absent,
    /// A daemon is there but busy, or the check itself failed. Never a reason to start another.
    Unresponsive,
}

pub struct Engine {
    paths: Paths,
    emit: Box<dyn Fn(Progress) + Send + Sync>,
    state: Mutex<State>,
    speech: Mutex<Option<Arc<Speech>>>,
    /// Held while connecting. Keeps the last result for callers that waited for it.
    link: Mutex<Option<Value>>,
    links: AtomicU64,
    /// The Start menu, read once.
    /// shortcut: an app installed later goes to the agent until a restart, reread it on a miss if
    /// that matters.
    pub apps: OnceLock<Vec<StartApp>>,
    /// The Claude Code program.
    pub claude: OnceLock<PathBuf>,
    /// Claude Code between two commands. A running command holds it itself.
    agent: Mutex<Option<Agent>>,
    /// Claude Code ended before it got a command, so it is not started ahead again.
    agent_broken: AtomicBool,
    /// Counts answers that may have left a box on the screen. The second value is the newest one
    /// whose box is still there, or 0.
    boxes: (AtomicU64, AtomicU64),
    /// How the next command was spoken, with the moment the voice ended.
    voice: Mutex<Option<(Voice, Instant)>>,
    /// The scroll that the last command did, and when.
    scrolled: Mutex<Option<(Edit, Instant)>>,
}

fn stage(status: &Value) -> &str {
    let state = status["session"]["state"].as_str().unwrap_or_default();
    if matches!(state, "paused" | "terminated" | "editing" | "reviewing") {
        return state;
    }
    match status["shell"]["phase"].as_str() {
        Some(phase) if !phase.is_empty() && phase != "idle" => phase,
        _ if state == "running" => "working",
        _ => "ready",
    }
}

/// The stage while a prompt runs, compared with the session as it was before the prompt.
fn prompt_stage<'a>(live: &'a Value, before: &Value) -> &'a str {
    let (session, before) = (&live["session"], &before["session"]);
    let stage = stage(live);
    if stage != "prompting" || session["observation_id"].is_null() {
        return stage;
    }
    match (session["next_seq"].as_u64(), before["next_seq"].as_u64()) {
        (Some(now), Some(then)) if now > then => "checking",
        _ if session["observation_id"] != before["observation_id"] => "observing",
        _ => stage,
    }
}

/// `lucius` prints every error as "Lucius: ...". Other lines are notices, such as
/// "Overlay hidden; trusted confirmation unavailable".
fn extract_error(stderr: &str) -> Option<String> {
    let mut lines = stderr.lines().rev();
    let error = lines.find_map(|line| line.trim().strip_prefix("Lucius:"))?;
    Some(error.trim_start().to_owned())
}

impl Engine {
    pub fn new(paths: Paths, emit: impl Fn(Progress) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            paths,
            emit: Box::new(emit),
            state: Mutex::default(),
            speech: Mutex::default(),
            link: Mutex::default(),
            links: AtomicU64::new(0),
            apps: OnceLock::new(),
            claude: OnceLock::new(),
            agent: Mutex::default(),
            agent_broken: AtomicBool::new(false),
            boxes: Default::default(),
            voice: Mutex::default(),
            scrolled: Mutex::default(),
        })
    }

    /// Prepares the workspace, starts speech, connects and keeps the status fresh.
    pub fn start(self: &Arc<Self>) {
        let engine = self.clone();
        // Takes a second, so it is ready before the first command.
        thread::spawn(move || {
            engine.apps.get_or_init(apps::installed);
        });
        let engine = self.clone();
        thread::spawn(move || {
            if let Err(error) = prepare_workspace(&engine.paths) {
                engine.offline(format!("Could not prepare the Lucius workspace: {error}"));
                return;
            }
            engine.restart_speech(None);
            engine.connect();
            while !engine.state.lock().unwrap().closed {
                thread::sleep(Duration::from_millis(2500));
                engine.refresh();
            }
        });
    }

    fn offline(&self, error: String) {
        (self.emit)(Progress {
            stage: Some("offline".into()),
            error: Some(error),
            ..Default::default()
        });
    }

    fn stage(&self, stage: &str) {
        (self.emit)(Progress {
            stage: Some(stage.into()),
            ..Default::default()
        });
    }

    fn report(&self, stage: &str, status: &Value) {
        let text = |value: &Value| {
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let agent = text(&status["shell"]["selected"]).or_else(|| text(&status["active_route"]));
        (self.emit)(Progress {
            stage: Some(stage.into()),
            agent: Some(agent.unwrap_or_else(|| "lucius".into())),
            mode: Some(text(&status["settings"]["mode"]).unwrap_or_else(|| "run".into())),
            ..Default::default()
        });
    }

    fn cli(&self, args: &[&str], timeout: Duration) -> Option<(i32, String)> {
        let mut command = process::command(&self.paths.binary);
        command.args(args).arg("--config").arg(&self.paths.config);
        process::run(command.current_dir(&self.paths.root), timeout)
    }

    fn session(&self, action: &[&str]) -> bool {
        let args = [&["session"], action].concat();
        matches!(self.cli(&args, Duration::from_secs(4)), Some((0, _)))
    }

    fn status(&self) -> Status {
        match self.cli(&["daemon", "status", "--json"], Duration::from_secs(4)) {
            Some((0, text)) => match serde_json::from_str::<Value>(&text) {
                Ok(mut reply) if reply["status"].is_object() => {
                    Status::Live(reply["status"].take())
                }
                _ => Status::Unresponsive,
            },
            // `Unavailable` in src/cli/mod.rs.
            Some((4, _)) => Status::Absent,
            _ => Status::Unresponsive,
        }
    }

    fn live_status(&self) -> Option<Value> {
        match self.status() {
            Status::Live(status) => Some(status),
            _ => None,
        }
    }

    /// The agent picked last, so a restart does not fall back to the one in the config.
    fn keep_agent(&self, agent: &str) {
        // A choice that cannot be saved still holds until the widget closes.
        let _ = fs::write(self.paths.data().join("picked-agent"), agent);
    }

    fn restore_agent(&self, status: Value) -> Value {
        // Another daemon's agent is not the widget's to change.
        let ours = self.state.lock().unwrap().daemon.is_some();
        match fs::read_to_string(self.paths.data().join("picked-agent")) {
            Ok(agent)
                if ours
                    && status["shell"]["selected"] != agent.as_str()
                    && self.session(&["select", &agent]) =>
            {
                self.live_status().unwrap_or(status)
            }
            _ => status,
        }
    }

    /// Attaches to the running daemon or starts one. `None` means offline, already reported.
    fn connect(self: &Arc<Self>) -> Option<Value> {
        let was_ready = self.state.lock().unwrap().ready;
        if was_ready && let Some(status) = self.live_status() {
            self.report(stage(&status), &status);
            return Some(status);
        }
        let seen = self.links.load(SeqCst);
        let mut link = self.link.lock().unwrap();
        if self.links.load(SeqCst) != seen {
            return link.clone();
        }
        self.stage("connecting");
        let status = self.attach().map(|status| self.restore_agent(status));
        {
            let mut state = self.state.lock().unwrap();
            state.ready = status.is_some();
            state.misses = 0;
        }
        match &status {
            Some(status) => self.report(stage(status), status),
            None => self.offline("Lucius isn't responding. Close it and open it again.".into()),
        }
        link.clone_from(&status);
        self.links.fetch_add(1, SeqCst);
        status
    }

    fn attach(self: &Arc<Self>) -> Option<Value> {
        for _ in 0..4 {
            match self.status() {
                Status::Live(status) => return Some(status),
                Status::Absent => break,
                Status::Unresponsive => thread::sleep(Duration::from_millis(250)),
            }
        }
        let running = self.state.lock().unwrap().daemon.clone();
        let child = match running {
            Some(child) => child,
            None if matches!(self.status(), Status::Absent) => self.start_daemon()?,
            None => return self.live_status(),
        };
        for _ in 0..60 {
            thread::sleep(Duration::from_millis(250));
            {
                let state = self.state.lock().unwrap();
                if state.closed
                    || !state
                        .daemon
                        .as_ref()
                        .is_some_and(|d| Arc::ptr_eq(d, &child))
                {
                    break;
                }
            }
            if let Some(status) = self.live_status() {
                return Some(status);
            }
        }
        // Ours may have quit because another daemon started first.
        self.live_status()
    }

    fn start_daemon(self: &Arc<Self>) -> Option<SharedChild> {
        let mut command = process::command(&self.paths.binary);
        command
            .args(["daemon", "run", "--config"])
            .arg(&self.paths.config)
            .current_dir(&self.paths.workspace)
            .env("LUCIUS_WIDGET", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let rules = workspace_rules(apps::default_browser_exe().as_deref());
        for (name, default) in [
            ("LUCIUS_AGY_MODEL", "gemini-helium-low"),
            ("LUCIUS_AGY_SYSTEM_PROMPT", rules.trim_end()),
        ] {
            if env::var_os(name).is_none_or(|value| value.is_empty()) {
                command.env(name, default);
            }
        }
        // The lock orders this with `shutdown`, so no daemon outlives the widget.
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return None;
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                drop(state);
                self.offline(format!(
                    "Lucius couldn't start: {error}. Reinstall it if this keeps happening."
                ));
                return None;
            }
        };
        let stderr = collect(child.stderr.take()?, 2048, true);
        let child = Arc::new(Mutex::new(child));
        state.daemon = Some(child.clone());
        drop(state);
        let (engine, watched) = (self.clone(), child.clone());
        thread::spawn(move || {
            // The pipe closes when the daemon ends, so this waits without polling.
            let stderr = stderr.recv().unwrap_or_default();
            process::wait(&watched, LONG);
            {
                let mut state = engine.state.lock().unwrap();
                if !state
                    .daemon
                    .as_ref()
                    .is_some_and(|d| Arc::ptr_eq(d, &watched))
                {
                    return;
                }
                state.daemon = None;
                state.ready = false;
            }
            // It is attached to the daemon that just ended.
            engine.agent.lock().unwrap().take();
            // Not an error when another daemon serves the widget.
            if engine.live_status().is_none() {
                let error = extract_error(&stderr);
                engine.offline(
                    error.unwrap_or_else(|| {
                        "Lucius stopped working. Try your command again.".into()
                    }),
                );
            }
        });
        Some(child)
    }

    /// Updates the idle status. One failed check says nothing: a busy daemon or a loaded PC
    /// also fails it.
    fn refresh(&self) {
        let idle = || {
            let state = self.state.lock().unwrap();
            state.turn.is_none() && !state.closed
        };
        if !idle() || self.link.try_lock().is_err() {
            return;
        }
        let live = self.live_status();
        if !idle() {
            return;
        }
        let mut state = self.state.lock().unwrap();
        if let Some(status) = live {
            state.ready = true;
            state.misses = 0;
            let ours = state.daemon.is_some();
            drop(state);
            self.report(stage(&status), &status);
            if ours && status["shell"]["selected"] == "claude" {
                self.warm_up();
            }
        } else if state.ready {
            state.misses += 1;
            if state.misses >= MISSES {
                state.ready = false;
                drop(state);
                self.offline("Lucius lost its connection. Try your command again.".into());
            }
        }
    }

    /// Starts the recognizer, or replaces `failed` unless another caller already did.
    fn restart_speech(&self, failed: Option<&Arc<Speech>>) {
        let mut speech = self.speech.lock().unwrap();
        if failed.is_some_and(|failed| speech.as_ref().is_none_or(|s| !Arc::ptr_eq(s, failed))) {
            return;
        }
        if let Some(old) = speech.take() {
            old.close();
        }
        if !self.state.lock().unwrap().closed {
            let words = self.paths.data().join("words.txt");
            let log = self.paths.data().join("speech.log");
            *speech = Speech::start(&self.paths.python, &self.paths.speech_script, &words, &log)
                .map(Arc::new);
        }
    }

    fn current(&self, turn: &Arc<Turn>) -> bool {
        let state = self.state.lock().unwrap();
        state.turn.as_ref().is_some_and(|t| Arc::ptr_eq(t, turn))
    }

    /// The turn still runs and nobody asked to cancel it.
    fn active(&self, turn: &Arc<Turn>) -> bool {
        !turn.cancelled.load(SeqCst) && self.current(turn)
    }

    fn finish(&self, turn: &Arc<Turn>, reply: Reply) {
        {
            let mut state = self.state.lock().unwrap();
            if !state.turn.as_ref().is_some_and(|t| Arc::ptr_eq(t, turn)) {
                return;
            }
            state.turn = None;
        }
        let _ = turn.reply.send(reply);
    }

    /// Runs one command to its end.
    pub fn send(self: &Arc<Self>, text: &str) -> Reply {
        let text = text.trim().to_owned();
        let valid = !text.is_empty() && text.encode_utf16().count() <= 2000;
        let (reply, done) = mpsc::channel();
        let turn = Arc::new(Turn {
            reply,
            cancelled: AtomicBool::new(false),
            child: Mutex::default(),
            started: Instant::now(),
            asked: AtomicBool::new(false),
            tool: OnceLock::new(),
            act: OnceLock::new(),
            steps: Mutex::default(),
            notes: Mutex::default(),
        });
        {
            let mut state = self.state.lock().unwrap();
            if !valid || state.closed || state.turn.is_some() {
                return Err("Invalid command or session is busy.".into());
            }
            state.turn = Some(turn.clone());
        }
        let (engine, running) = (self.clone(), turn.clone());
        thread::spawn(move || {
            let voice = engine.voice.lock().unwrap().take();
            // `None` means the turn was cancelled, and the canceller answers.
            let reply = engine
                .perform(&running, &text)
                .filter(|_| engine.active(&running));
            let result = match &reply {
                Some(Ok(_)) => "ok",
                Some(Err(_)) => "failed",
                None => "cancelled",
            };
            let done = running.started.elapsed();
            let why = reply
                .as_ref()
                .and_then(|reply| reply.as_ref().err())
                .cloned();
            if let Some(reply) = reply {
                engine.finish(&running, reply);
                engine.refresh();
            }
            engine.record(&running, &text, voice, result, why, done);
        });
        // Multi-step agent tasks pass 2 minutes.
        done.recv_timeout(Duration::from_secs(300))
            .unwrap_or_else(|_| {
                self.cancel_turn(&turn, "Timed out. Check results before retrying.");
                done.recv().unwrap_or_else(|_| Err("Widget closed.".into()))
            })
    }

    /// Adds the command to timing.jsonl. A log that cannot be written must not stop anything.
    fn record(
        &self,
        turn: &Turn,
        text: &str,
        voice: Option<(Voice, Instant)>,
        result: &str,
        why: Option<String>,
        done: Duration,
    ) {
        let voice = voice.filter(|(voice, _)| voice.text == text);
        let spoken = voice.as_ref().map(|(_, end)| turn.started - *end);
        let mut whys = turn.notes.lock().unwrap().clone();
        whys.extend(why);
        let why = (!whys.is_empty()).then(|| whys.join("; "));
        let entry = json!({
            "at": log::clock(),
            "text": text,
            "route": if turn.asked.load(SeqCst) { "agent" } else { "local" },
            "result": result,
            "why": why,
            // Of these two the recognizer mostly works while the silence still lasts.
            "endpoint_ms": log::millis(voice.as_ref().map(|(voice, _)| voice.endpoint)),
            "stt_ms": log::millis(voice.as_ref().map(|(voice, _)| voice.stt)),
            // From the start of the command.
            "first_tool_ms": log::millis(turn.tool.get().copied()),
            "first_act_ms": log::millis(turn.act.get().copied()),
            "steps": *turn.steps.lock().unwrap(),
            "command_ms": log::millis(Some(done)),
            // From the end of the voice.
            "total_ms": log::millis(Some(done + spoken.unwrap_or_default())),
        });
        let _ = log::append(&self.paths.data().join("timing.jsonl"), &entry);
    }

    fn switch_clips(&self, clips: Clips) -> Reply {
        let gone = |error: io::Error| match error.kind() {
            io::ErrorKind::NotFound => Ok(()),
            _ => Err(error),
        };
        let folder = self.paths.clips();
        let (done, answer) = match clips {
            Clips::Save => (
                fs::write(self.paths.save_clips(), ""),
                format!(
                    "30 rekaman mic terakhir sekarang disimpan di {}. Bilang \"stop simpan rekaman suara\" untuk berhenti.",
                    folder.display()
                ),
            ),
            Clips::Stop => (
                fs::remove_file(self.paths.save_clips()).or_else(gone),
                "Rekaman mic tidak disimpan lagi.".to_owned(),
            ),
            Clips::Delete => (
                fs::remove_dir_all(folder).or_else(gone),
                "Rekaman mic sudah dihapus.".to_owned(),
            ),
        };
        done.map(|()| answer)
            .map_err(|error| format!("Gagal: {error}"))
    }

    fn perform(self: &Arc<Self>, turn: &Arc<Turn>, text: &str) -> Option<Reply> {
        (self.emit)(Progress {
            said: Some(text.to_owned()),
            ..Default::default()
        });
        if let Some(clips) = clips_switch(text) {
            return Some(self.switch_clips(clips));
        }
        self.prompt(turn, text, false)
    }

    fn prompt(self: &Arc<Self>, turn: &Arc<Turn>, text: &str, retried: bool) -> Option<Reply> {
        let fail = |error: &str| Some(Err(error.to_owned()));
        process::release_foreground();
        let status = self.connect();
        if !self.active(turn) {
            return None;
        }
        let Some(mut status) = status else {
            return fail("Lucius isn't ready yet. Try again in a moment.");
        };
        let state = |status: &Value| {
            status["session"]["state"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        if matches!(&*state(&status), "editing" | "reviewing") {
            return fail("Selesaikan input atau tinjauan di DeskDive dulu.");
        }
        if let Some(agent) = agent_switch(text) {
            if !self.session(&["select", &agent]) {
                return Some(Err(format!("Gagal ganti ke {agent}.")));
            }
            self.keep_agent(&agent);
            (self.emit)(Progress {
                agent: Some(agent.clone()),
                ..Default::default()
            });
            return Some(Ok(String::new()));
        }
        if let Some(model) = model_switch(text) {
            return Some(self.switch_model(&model, &status));
        }
        // Only a fresh user command may resume a stopped session. Rust enforces the review gates.
        if matches!(&*state(&status), "paused" | "terminated") {
            let resumed = self.session(&["resume"]);
            if !self.active(turn) {
                return None;
            }
            if !resumed {
                return fail("Sesi masih terkunci. Selesaikan tinjauan di DeskDive.");
            }
            status = self.live_status().unwrap_or_default();
            if !self.active(turn) {
                return None;
            }
            if !matches!(&*state(&status), "ready" | "listening") {
                return fail("Sesi belum siap. Periksa status DeskDive.");
            }
        }
        let recipe = recipes::parse(text);
        let job = recipe.is_none().then(|| self.job(text)).flatten();
        // Any other command ends what "lagi" refers to. A scroll sets it again.
        self.scrolled.lock().unwrap().take();
        if let Some(job) = job
            && let Some(reply) = self.run_job(turn, &job, &status)?
        {
            return Some(reply);
        }
        if self.state.lock().unwrap().daemon.is_none() {
            return fail(FOREIGN_DAEMON);
        }
        if let Some(recipe) = recipe {
            return self.discord(turn, &recipe, &status);
        }
        self.report("prompting", &status);
        let command = command_text(text);
        let local = self.is_local(&command);
        if !local {
            turn.asked.store(true, SeqCst);
            self.clear_boxes(self.boxes.1.load(SeqCst));
        }
        if !local
            && status["shell"]["selected"] == "claude"
            && let Some(reply) = self.ask_claude(turn, text, &status)?
        {
            return Some(reply);
        }
        let mut run = self.run_command(&command);
        run.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = match self.spawn(turn, &mut run)? {
            Ok(child) => child,
            Err(error) => return Some(Err(format!("Failed to run Lucius: {error}"))),
        };
        let (stdout, stderr) = {
            let mut child = child.lock().unwrap();
            (
                collect(child.stdout.take()?, 65536, false),
                collect(child.stderr.take()?, 8192, true),
            )
        };
        self.watch(turn, &child, status);
        let code = process::wait(&child, LONG).unwrap_or(-1);
        let (stdout, stderr) = (collected(&stdout), collected(&stderr));
        if !self.active(turn) {
            return None;
        }
        *turn.child.lock().unwrap() = None;
        // A launch can be refused when the foreground changes under it. Opening an app twice
        // is harmless.
        let launch = matches!(app_command(text), Some(("buka" | "open", _)));
        if code != 0 && !retried && launch && stderr.contains("did not finish") {
            thread::sleep(Duration::from_millis(500));
            return self
                .active(turn)
                .then(|| self.prompt(turn, text, true))
                .flatten();
        }
        if code != 0 {
            let error = extract_error(&stderr);
            return Some(Err(
                error.unwrap_or_else(|| format!("Command failed (code {code})."))
            ));
        }
        if local {
            return Some(Ok(String::new()));
        }
        let answer = verdict(&stdout);
        // `lucius run` does not say whether its agent drew, but only answers come with a box.
        if answer.as_ref().is_ok_and(|text| !text.is_empty()) {
            self.expire_boxes();
        }
        Some(answer)
    }

    fn clear_boxes(&self, drawn: u64) {
        let newest = &self.boxes.1;
        if drawn != 0
            && newest.compare_exchange(drawn, 0, SeqCst, SeqCst).is_ok()
            // Otherwise the phrase would go to the agent.
            && self.is_local(CLEAR_BOXES)
        {
            process::run(&mut self.run_command(CLEAR_BOXES), Duration::from_secs(5));
        }
    }

    /// Removes the boxes of the last answer after a while, or before the next request to an agent.
    fn expire_boxes(self: &Arc<Self>) {
        let drawn = self.boxes.0.fetch_add(1, SeqCst) + 1;
        self.boxes.1.store(drawn, SeqCst);
        let engine = self.clone();
        thread::spawn(move || {
            thread::sleep(BOX_TIME);
            while engine.state.lock().unwrap().turn.is_some() {
                thread::sleep(Duration::from_secs(1));
            }
            if !engine.state.lock().unwrap().closed {
                engine.clear_boxes(drawn);
            }
        });
    }

    /// DeskDive carries this command out itself, without an agent: a phrase from the config or a
    /// session word.
    // shortcut: reads only double-quoted phrases under [aliases.phrases], use a TOML parser if
    // configs are written differently. A missed phrase just goes to the agent.
    fn is_local(&self, command: &str) -> bool {
        let plain = |text: &str| {
            let words: Vec<_> = text.split_whitespace().collect();
            let text = words.join(" ").to_lowercase();
            text.trim_end_matches(['.', '!']).to_owned()
        };
        let command = plain(command);
        let first = command.split(' ').next().unwrap_or_default();
        if matches!(first, "stop" | "cancel" | "pause" | "resume" | "reset") {
            return true;
        }
        let config = fs::read_to_string(&self.paths.config).unwrap_or_default();
        config
            .lines()
            .map(str::trim)
            .skip_while(|line| *line != "[aliases.phrases]")
            .skip(1)
            .take_while(|line| !line.starts_with('['))
            .filter_map(|line| line.strip_prefix('"')?.split_once('"'))
            .any(|(phrase, _)| plain(phrase) == command)
    }

    /// Keeps the choice for later starts and ends the open process, so the next one uses it.
    fn switch_model(&self, model: &str, status: &Value) -> Reply {
        let file = chosen_model(&self.paths);
        let saved = if model == "default" {
            fs::remove_file(file).or_else(|error| match error.kind() {
                io::ErrorKind::NotFound => Ok(()),
                _ => Err(error),
            })
        } else {
            fs::write(file, model)
        };
        saved
            .and_then(|()| prepare_workspace(&self.paths))
            .map_err(|error| format!("Gagal menyimpan model: {error}"))?;
        self.agent.lock().unwrap().take();
        self.agent_broken.store(false, SeqCst);
        if status["shell"]["selected"] != "claude" {
            if !self.session(&["select", "claude"]) {
                return Err("Model tersimpan, tapi gagal ganti ke claude.".into());
            }
            self.keep_agent("claude");
            (self.emit)(Progress {
                agent: Some("claude".into()),
                ..Default::default()
            });
        }
        Ok(format!("Sekarang pakai Claude {model}."))
    }

    fn start_agent(&self) -> io::Result<Agent> {
        let claude = self.claude.get_or_init(|| "claude.exe".into());
        Agent::start(
            claude,
            &self.paths.binary,
            &self.paths.config,
            &self.paths.workspace,
            claude_model(&self.paths).as_deref(),
            &workspace_rules(apps::default_browser_exe().as_deref()),
        )
    }

    /// Has a Claude Code process ready before the next command.
    fn warm_up(&self) {
        let mut agent = self.agent.lock().unwrap();
        // The lock orders this with `shutdown`, so no process outlives the widget.
        if self.state.lock().unwrap().closed || self.agent_broken.load(SeqCst) {
            return;
        }
        if agent.as_ref().is_some_and(|a| a.unused() && !a.alive()) {
            self.agent_broken.store(true, SeqCst);
            *agent = None;
        } else if !agent.as_ref().is_some_and(Agent::fresh) {
            *agent = self.start_agent().ok();
        }
    }

    /// The outer `None` means the turn was cancelled, the inner one that Claude Code did not run
    /// and changed nothing.
    fn ask_claude(
        self: &Arc<Self>,
        turn: &Arc<Turn>,
        text: &str,
        status: &Value,
    ) -> Option<Option<Reply>> {
        let ready = self.agent.lock().unwrap().take().filter(Agent::fresh);
        let mut agent = match ready.map_or_else(|| self.start_agent(), Ok) {
            Ok(agent) => agent,
            Err(error) => {
                turn.note(format!("claude did not start: {error}"));
                return Some(None);
            }
        };
        {
            let mut slot = turn.child.lock().unwrap();
            if !self.active(turn) {
                return None;
            }
            *slot = Some(agent.child.clone());
        }
        let mut drew = false;
        let answer = agent.ask(text, |tool| {
            turn.called(tool);
            drew |= tool.ends_with("overlay_annotate");
            let stage = if tool.ends_with("desktop_observe") {
                "observing"
            } else {
                "working"
            };
            self.report(stage, status);
        });
        if drew {
            self.expire_boxes();
        }
        if !self.active(turn) {
            return None;
        }
        *turn.child.lock().unwrap() = None;
        Some(match answer {
            Ok(reply) => {
                *self.agent.lock().unwrap() = Some(agent);
                Some(verdict(&reply))
            }
            Err(Failure::Unused(why)) => {
                turn.note(format!("claude not used: {why}"));
                None
            }
            Err(Failure::Midway(why)) => Some(Err(format!(
                "Claude berhenti di tengah perintah ({why}). Periksa hasilnya."
            ))),
        })
    }

    fn run_command(&self, prompt: &str) -> std::process::Command {
        let mut command = process::command(&self.paths.binary);
        command
            .args(["run", "--text-only", "--config"])
            .arg(&self.paths.config)
            .args(["--prompt", prompt])
            .current_dir(&self.paths.workspace);
        command
    }

    /// Starts the turn's child unless the turn was cancelled first (`None`).
    fn spawn(
        &self,
        turn: &Arc<Turn>,
        command: &mut std::process::Command,
    ) -> Option<io::Result<SharedChild>> {
        let mut slot = turn.child.lock().unwrap();
        if !self.active(turn) {
            return None;
        }
        Some(command.spawn().map(|child| {
            let child = Arc::new(Mutex::new(child));
            *slot = Some(child.clone());
            child
        }))
    }

    /// Reports the stage while `child` is the turn's child.
    fn watch(self: &Arc<Self>, turn: &Arc<Turn>, child: &SharedChild, before: Value) {
        let (engine, turn, child) = (self.clone(), turn.clone(), child.clone());
        thread::spawn(move || {
            loop {
                thread::sleep(Duration::from_millis(450));
                let running = || {
                    let slot = turn.child.lock().unwrap();
                    slot.as_ref().is_some_and(|c| Arc::ptr_eq(c, &child))
                };
                if !running() {
                    return;
                }
                let Some(live) = engine.live_status() else {
                    continue;
                };
                let stage = prompt_stage(&live, &before);
                if stage != "ready" && running() && engine.active(&turn) {
                    engine.report(stage, &live);
                }
            }
        });
    }

    fn discord(&self, turn: &Arc<Turn>, recipe: &Recipe, status: &Value) -> Option<Reply> {
        self.report("working", status);
        process::run(
            &mut self.run_command("buka discord"),
            Duration::from_secs(15),
        );
        let reply = self.mcp(turn, |mcp| recipes::run(mcp, recipe))?;
        Some(reply.map(|()| String::new()))
    }

    fn job(&self, text: &str) -> Option<Job> {
        if let Some(edit) = recipes::parse_edit(text).or_else(|| self.again(text)) {
            return Some(Job::Edit(edit));
        }
        if let Some(address) = web_search(text) {
            return Some(Job::Search(address));
        }
        if let Some((address, named)) = account_search(text)
            && (named || apps::front_titles().contains("Instagram"))
        {
            return Some(Job::Search(address));
        }
        let apps = || self.apps.get_or_init(apps::installed);
        if browser_request(text) {
            let app = apps::browser_app(&apps::default_browser_exe()?, apps())?;
            return Some(open_or_focus(app));
        }
        if let Some(name) = go_command(text) {
            let app = apps::resolve_heard(&name, apps())?;
            return Some(open_or_focus(app));
        }
        let (verb, name) = app_command(text)?;
        if verb != "tutup" {
            return match apps::resolve_heard(&name, apps()) {
                Some(app) => Some(open_or_focus(app)),
                None => site(&name).map(|address| Job::Search(address.to_owned())),
            };
        }
        let app = apps::resolve(&name, apps())?;
        let windows = apps::windows_of(app, &apps::open_windows());
        (!windows.is_empty()).then_some(Job::Close(windows))
    }

    /// The outer `None` means the turn was cancelled, the inner one that the job is for the agent.
    fn run_job(&self, turn: &Arc<Turn>, job: &Job, status: &Value) -> Option<Option<Reply>> {
        self.report("working", status);
        let done = self.mcp(turn, |mcp| match job {
            Job::Edit(edit) => recipes::edit(mcp, edit),
            Job::Open(app) => {
                recipes::native(mcp, "launch_app", std::slice::from_ref(&app.id)).map(|()| true)
            }
            Job::Focus(window, app) => recipes::focus(mcp, window, &app.id).map(|()| true),
            Job::Close(windows) => recipes::native(mcp, "close_app", windows).map(|()| true),
            Job::Search(address) => {
                recipes::native(mcp, "open_url", std::slice::from_ref(address)).map(|()| true)
            }
        })?;
        if let (Job::Edit(edit), Ok(true)) = (job, &done)
            && recipes::is_scroll(edit)
        {
            *self.scrolled.lock().unwrap() = Some((edit.clone(), Instant::now()));
        }
        Some(match done {
            Ok(done) => done.then(|| Ok(String::new())),
            Err(error) => Some(Err(error)),
        })
    }

    /// Runs `work` on a `lucius mcp` of its own. `None` when the turn was cancelled.
    fn mcp<T>(
        &self,
        turn: &Arc<Turn>,
        work: impl FnOnce(&mut Mcp) -> Result<T, String>,
    ) -> Option<Result<T, String>> {
        let mut command = process::command(&self.paths.binary);
        command
            .args(["mcp", "--config"])
            .arg(&self.paths.config)
            .current_dir(&self.paths.workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let child = match self.spawn(turn, &mut command)? {
            Ok(child) => child,
            Err(error) => return Some(Err(format!("Failed to run Lucius: {error}"))),
        };
        let (stdin, stdout) = {
            let mut child = child.lock().unwrap();
            (child.stdin.take()?, child.stdout.take()?)
        };
        let (heard, replies) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(reply) = serde_json::from_str::<Value>(&line)
                    && heard.send(reply).is_err()
                {
                    return;
                }
            }
        });
        let mut mcp = Mcp {
            stdin,
            replies,
            id: 0,
            turn,
            cancelled: &|| !self.active(turn),
        };
        let result = work(&mut mcp);
        process::kill(&child);
        if !self.active(turn) {
            return None;
        }
        *turn.child.lock().unwrap() = None;
        Some(result)
    }

    fn cancel_turn(&self, turn: &Arc<Turn>, error: &str) {
        if !self.current(turn) {
            return;
        }
        {
            // Locked before the flag, so the log cannot be written without the reason.
            let mut notes = turn.notes.lock().unwrap();
            if turn.cancelled.swap(true, SeqCst) {
                return;
            }
            notes.push(error.to_owned());
        }
        let mut error = error;
        let child = turn.child.lock().unwrap().take();
        if let Some(child) = child {
            self.stage("cancelling");
            process::kill(&child);
            if !self.session(&["stop"]) {
                error = "Belum bisa memastikan perintah berhenti. Periksa hasilnya.";
            }
        }
        self.finish(turn, Err(error.to_owned()));
        self.refresh();
    }

    pub fn cancel(&self) {
        let turn = self.state.lock().unwrap().turn.clone();
        if let Some(turn) = turn {
            self.cancel_turn(&turn, "Cancelled.");
        }
    }

    /// The command in a clip recorded while nothing runs, and the silence in milliseconds after
    /// which the speaker is done.
    pub fn hear(&self, wav: &[u8]) -> (Hearing, u64) {
        let (start, mut said) = (Instant::now(), String::new());
        let command = self.recognize(wav, &mut said);
        let silence = match &command {
            Err(_) => 0,
            Ok(None) => SILENCE,
            Ok(Some(text)) if trails_off(text) => THINKING,
            // Before `unfinished`, so "ke discord saya" does not wait.
            Ok(Some(text)) if self.is_whole(text) => QUICK,
            Ok(Some(text)) if unfinished(text) => THINKING,
            Ok(Some(_)) => USUAL,
        };
        let stt = start.elapsed();
        let hearing = Hearing { command, said, stt };
        (hearing, silence)
    }

    /// Nothing can follow this command, and doing it too early harms nothing.
    fn is_whole(&self, text: &str) -> bool {
        let closes = |word: &String| word.starts_with("tutup") || word == "close";
        if without_fillers(text).iter().any(closes) {
            return false;
        }
        agent_switch(text).is_some()
            || model_switch(text).is_some()
            || self.is_local(&command_text(text))
            || matches!(
                self.job(text),
                Some(Job::Open(_) | Job::Focus(..) | Job::Edit(Edit::Press(..) | Edit::Repeat(..)))
            )
    }

    /// The scroll that a bare "lagi" asks for.
    fn again(&self, text: &str) -> Option<Edit> {
        again(self.scrolled.lock().unwrap().as_ref(), text)
    }

    /// Notes how a clip was heard, for the timing log and the saved clips.
    pub fn heard(&self, wav: &[u8], hearing: &Hearing, silence: Duration) {
        if let Ok(Some(text)) = &hearing.command {
            let voice = Voice {
                text: text.clone(),
                endpoint: silence,
                stt: hearing.stt,
            };
            let end = Instant::now().checked_sub(silence);
            *self.voice.lock().unwrap() = end.map(|end| (voice, end));
        }
        if self.paths.save_clips().exists() {
            let _ = log::save_clip(&self.paths.clips(), wav, &hearing.said);
        }
    }

    fn recognize(&self, wav: &[u8], said: &mut String) -> Result<Option<String>, String> {
        let Some(speech) = self.speech.lock().unwrap().clone() else {
            return Err("Local speech transcription not installed. Type a command or install target\\speech.".into());
        };
        let names = apps::names_in(&apps::open_windows());
        let Some(heard) = speech.transcribe(wav, &names) else {
            self.restart_speech(Some(&speech));
            return Err(
                "Pengenal suara berhenti dan dimulai ulang. Klik mic lagi atau ketik perintah."
                    .into(),
            );
        };
        let heard = heard.trim();
        heard.clone_into(said);
        let stop = interruption(heard).is_some_and(|next| next.is_empty());
        Ok((!stop && self.is_request(heard)).then(|| heard.to_owned()))
    }

    /// Fillers and stray words from the mic must not reach anything.
    fn is_request(&self, heard: &str) -> bool {
        // "ketik halo" types a filler.
        if recipes::parse_edit(heard).is_some() || self.again(heard).is_some() {
            return true;
        }
        match &without_fillers(heard)[..] {
            [] => false,
            [word] => self.is_local(word),
            _ => true,
        }
    }

    /// Judges speech heard while a command runs. `None` keeps the command running, otherwise it
    /// was cancelled and the follow-up command is returned (empty means stop only).
    pub fn interrupt(&self, wav: &[u8]) -> Option<String> {
        let turn = self.state.lock().unwrap().turn.clone()?;
        let speech = self.speech.lock().unwrap().clone()?;
        let names = apps::names_in(&apps::open_windows());
        let Some(heard) = speech.transcribe(wav, &names) else {
            self.restart_speech(Some(&speech));
            return None;
        };
        if !self.current(&turn) {
            return None;
        }
        let next = interruption(heard.trim())?;
        if !next.is_empty() && !self.is_request(&next) {
            return None;
        }
        self.cancel_turn(&turn, "Cancelled.");
        Some(next)
    }

    /// Ends the running command and the daemon, if this widget started it.
    pub fn shutdown(&self) {
        let (daemon, turn) = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return;
            }
            state.closed = true;
            (state.daemon.take(), state.turn.clone())
        };
        if let Some(speech) = self.speech.lock().unwrap().take() {
            speech.close();
        }
        if let Some(turn) = turn {
            turn.cancelled.store(true, SeqCst);
            if let Some(child) = turn.child.lock().unwrap().take() {
                process::kill(&child);
            }
            self.finish(&turn, Err("Widget closed.".into()));
        }
        self.agent.lock().unwrap().take();
        if let Some(daemon) = daemon {
            self.cli(&["daemon", "stop"], Duration::from_secs(3));
            if process::wait(&daemon, Duration::from_millis(800)).is_none() {
                process::kill(&daemon);
            }
        }
    }
}

struct Mcp<'a> {
    stdin: ChildStdin,
    replies: mpsc::Receiver<Value>,
    id: u64,
    turn: &'a Turn,
    cancelled: &'a dyn Fn() -> bool,
}

impl Mcp<'_> {
    fn write(&mut self, message: Value) -> Result<(), String> {
        writeln!(self.stdin, "{message}").map_err(|_| "lucius mcp stopped.".into())
    }
}

impl Transport for Mcp<'_> {
    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.id += 1;
        if let Some(tool) = params["name"].as_str() {
            self.turn.called(tool);
        }
        self.write(json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params }))?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let mut reply = self
                .replies
                .recv_timeout(left)
                .map_err(|error| match error {
                    mpsc::RecvTimeoutError::Timeout => "lucius mcp timed out.",
                    mpsc::RecvTimeoutError::Disconnected => "lucius mcp stopped.",
                })?;
            if reply["id"] != self.id {
                continue;
            }
            if !reply["error"].is_null() {
                let message = reply["error"]["message"].as_str();
                return Err(message.unwrap_or("Desktop action failed.").to_owned());
            }
            return Ok(reply["result"].take());
        }
    }

    fn notify(&mut self, method: &str) -> Result<(), String> {
        self.write(json!({ "jsonrpc": "2.0", "method": method }))
    }

    fn pause(&mut self, ms: u64) {
        thread::sleep(Duration::from_millis(ms));
    }

    fn cancelled(&self) -> bool {
        (self.cancelled)()
    }
}

fn open_or_focus(app: &apps::StartApp) -> Job {
    let window = apps::windows_of(app, &apps::open_windows())
        .into_iter()
        .next();
    window.map_or_else(
        || Job::Open(app.clone()),
        |window| Job::Focus(window, app.clone()),
    )
}

fn again(last: Option<&(Edit, Instant)>, text: &str) -> Option<Edit> {
    last.filter(|(_, at)| at.elapsed() < AGAIN && recipes::repeats(text))
        .map(|(edit, _)| edit.clone())
}

#[cfg(test)]
mod tests {
    /// Only guards the wording: what the model does with it has to be tried by voice.
    #[test]
    fn the_rules_cover_signatures_doubt_and_the_default_browser() {
        let rules = super::workspace_rules(Some(r"C:\Apps\hytam.exe"));
        assert!(rules.contains("-# by Lucius"));
        assert!(rules.contains("type nothing into the chat"));
        assert!(rules.contains(r"The default browser is C:\Apps\hytam.exe."));
        assert_eq!(super::workspace_rules(None), super::RULES);
    }

    use super::*;

    #[test]
    fn lagi_repeats_only_a_recent_scroll() {
        let scroll = Edit::Press("scroll bawah", &["PageDown"]);
        let recent = (scroll.clone(), Instant::now());
        assert_eq!(again(Some(&recent), "sekali lagi"), Some(scroll.clone()));
        assert_eq!(again(Some(&recent), "buka discord"), None);
        assert_eq!(again(None, "lagi"), None);
        if let Some(then) = Instant::now().checked_sub(AGAIN) {
            assert_eq!(again(Some(&(scroll, then)), "lagi"), None);
        }
    }

    #[test]
    fn stage_prefers_gates_then_the_agent_phase() {
        let status = |state: &str, phase: &str| json!({ "session": { "state": state }, "shell": { "phase": phase } });
        for (state, phase, expected) in [
            ("paused", "prompting", "paused"),
            ("reviewing", "idle", "reviewing"),
            ("running", "prompting", "prompting"),
            ("running", "idle", "working"),
            ("ready", "idle", "ready"),
        ] {
            assert_eq!(stage(&status(state, phase)), expected);
        }
        assert_eq!(stage(&Value::Null), "ready");
    }

    #[test]
    fn prompt_stage_follows_the_session_counters() {
        let at = |observation: Value, seq: u64| {
            json!({
                "session": { "state": "running", "observation_id": observation, "next_seq": seq },
                "shell": { "phase": "prompting" }
            })
        };
        let before = at(json!(1), 5);
        assert_eq!(prompt_stage(&at(Value::Null, 9), &before), "prompting");
        assert_eq!(prompt_stage(&at(json!(1), 5), &before), "prompting");
        assert_eq!(prompt_stage(&at(json!(2), 5), &before), "observing");
        assert_eq!(prompt_stage(&at(json!(2), 6), &before), "checking");
    }

    #[test]
    fn errors_prefer_the_last_lucius_line() {
        let hidden = "Overlay hidden; trusted confirmation unavailable";
        let error = extract_error(&format!("Lucius: a\nLucius: b\n{hidden}\n"));
        assert_eq!(error.as_deref(), Some("b"));
        assert_eq!(extract_error(&format!("task_kind=run\n{hidden}\n")), None);
        assert_eq!(extract_error(""), None);
    }
}
