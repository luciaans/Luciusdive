<div align="center">
  <img src="assets/lucius-logo.png" alt="Lucius logo" width="220" />
  <h1>Lucius</h1>
  <p><strong>Talk. Type. Let any AI drive your desktop.</strong></p>
  <p>
    <a href="LICENSE-MIT"><img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg"></a>
    <img alt="Platform: Windows" src="https://img.shields.io/badge/platform-Windows-0078D4?logo=windows&logoColor=white">
    <img alt="Rust 1.89+" src="https://img.shields.io/badge/rust-1.89%2B-orange?logo=rust">
    <img alt="Speech: local and offline" src="https://img.shields.io/badge/speech-local%20%C2%B7%20offline-8A2BE2">
  </p>
</div>

Lucius is a **voice-first desktop agent for Windows**. It connects the AI or coding CLI you already use — **OpenCode**, Claude Code, Codex, Gemini CLI, Cursor, and more — to your real desktop through a small native widget, local speech recognition, and a policy-checked MCP control layer.

Talk or type in Indonesian or English. Ask a question, switch agents mid-session, or tell Lucius to open an app, type into the window in front, or carry out a multi-step desktop task. Fast, predictable actions run locally without calling a model at all.

## Contents

- [Highlights](#highlights)
- [Quick start](#quick-start)
- [Using the widget](#using-the-widget)
- [Connect your AI or CLI](#connect-your-ai-or-cli)
- [How it works](#how-it-works)
- [Privacy and safety](#privacy-and-safety)
- [Troubleshooting](#troubleshooting)
- [Development](#development)
- [Documentation](#documentation)
- [License](#license)

## Highlights

- **Connect any AI or CLI** — OpenCode is the default, preconfigured with `opencode/deepseek-v4.1-flash-free`. Bring Claude Code, Codex, Gemini CLI, Antigravity, Cursor, Copilot, Qwen, Goose, Droid, Grok, Cline, Kiro, DSH, or a custom ACP agent; each CLI keeps its own login and permissions.
- **Voice-first with local speech** — Qwen3-ASR runs on your GPU through Vulkan. Audio never leaves the machine for transcription, and the model loads offline after setup.
- **Real desktop control** — Six MCP tools expose observation, actions, annotations, and session control. Every action is checked by the local daemon before it reaches Windows.
- **Instant local commands** — Launch and close apps, type text, save, undo/redo, copy/paste, manage tabs, search YouTube or Google, and send Discord DMs without a model in the loop.
- **Safe by design** — The model never bypasses policy. Desktop actions require a fresh observation (`state_handle`), risky steps can ask for local confirmation, and protected actions stay protected.
- **No telemetry** — No built-in analytics or crash uploader. Timing logs, transcripts, and clips stay on your PC.

## Quick start

### Requirements

| Need | Details |
| --- | --- |
| OS | Windows 10 or 11 (the widget targets Windows; the Rust daemon, CLI, and MCP server also build on Linux and macOS) |
| Rust | 1.89 or newer |
| Default agent | [OpenCode](https://opencode.ai) — `opencode models` should list `opencode/deepseek-v4.1-flash-free` |
| Speech | [uv](https://docs.astral.sh/uv/) and Python 3.12 |
| GPU | Vulkan-capable GPU with about 2.4 GB free VRAM for the 1.7B speech model |

Other agent CLIs are optional. Sign in to any CLI you plan to use the same way you normally would.

### 1. Clone the repository

```powershell
git clone https://github.com/luciaans/Luciusdive.git
cd Luciusdive
```

### 2. Set up local speech once

The last command downloads the speech model (about 2 GB). `desktop/speech.py` loads it offline afterwards.

```powershell
uv venv target/speech --python 3.12
uv pip install --python target/speech -r desktop/requirements.txt
target/speech/Scripts/python.exe -c "from huggingface_hub import hf_hub_download as d; d('handy-computer/Qwen3-ASR-1.7B-gguf', 'Qwen3-ASR-1.7B-Q8_0.gguf')"
```

If your GPU has less VRAM, download the smaller model from `handy-computer/Qwen3-ASR-0.6B-gguf` (`Qwen3-ASR-0.6B-Q8_0.gguf`, about 1.1 GB) instead. When both exist, the widget prefers the 1.7B model.

### 3. Build and launch the widget

```powershell
cargo build --release --locked
cargo run --release --locked --manifest-path desktop-gpui/Cargo.toml
```

Or start the built binary directly:

```powershell
.\desktop-gpui\target\release\lucius-widget.exe
```

The widget starts its own daemon with `desktop/lucius.toml`, prepares `%APPDATA%\lucius\workspace`, and waits for the **Ready** status. It stops only the daemon it started. If another daemon is already running, the widget refuses agent commands on purpose — stop it first:

```powershell
.\target\release\lucius.exe daemon stop --config desktop/lucius.toml
```

The binaries are not code-signed, so Windows SmartScreen may warn you the first time. Choose **More info → Run anyway**.

## Using the widget

- Click the **microphone** button to start listening. Click it again or press `Esc` to stop. The widget transcribes at your first pause. It waits about 0.6 s after a command that nothing can follow, 0.8 s after most sentences, and 1.5 s when you stop mid-sentence.
- Or click **type** / the **Talk or type** bar and type a command.
- Ask questions and they are answered; commands are executed. Commands only report back when they fail.

### Local commands (no model needed)

| Command | What it does |
| --- | --- |
| `buka <app>` / `open <app>` | Launch an installed app with an unambiguous Start menu name |
| `tutup <app>` / `close <app>` | Close that app |
| `ketik <text>` | Type text into the window in front |
| `simpan`, `undo`, `redo`, `pilih semua`, `salin`, `tempel` | Save, undo, redo, select all, copy, paste |
| `tab baru`, `tutup tab` | New tab / close tab in browsers and File Explorer |
| `cari <words> di youtube` / `di google` | Open search results |
| `buka youtube terus cari <words>` | Open YouTube and search |
| `cari <name> di discord` | Open a Discord direct message |
| `kirim <message> ke <name> di discord` | Send a DM to an exact name — never to a channel |

Direct commands never press Enter on their own. `ketik` only types what you asked for.

### Switch agents and models

The default agent is **OpenCode** with DeepSeek V4.1 Flash Free. The widget writes `%APPDATA%\lucius\workspace\opencode.json` on every start:

```json
{"model":"opencode/deepseek-v4.1-flash-free","permission":{"*":"deny","lucius_*":"allow"}}
```

Your model and other settings are kept. The `permission` block is always reset, so OpenCode can use only the Lucius desktop tools, not its own shell, file or web tools.

Say or type:

- `pakai opencode`, `pakai claude`, `pakai codex`, `pakai gemini`, `use agy`
- Also available: `cursor`, `copilot`, `qwen`, `goose`, `droid`, `grok`, `cline`, `kiro`, `dsh`
- For Claude Code: `pakai haiku`, `pakai sonnet`, `pakai opus`, `model fable`, or `model default`
- While a task is running: `stop` or `Lucius, <new command>` interrupts it

When Claude Code is selected, the widget keeps one `claude` process warm between commands for faster responses, and restarts it after 15 commands, 10 idle minutes, a cancel, or a model change.

### Teach Lucius names

Edit `%APPDATA%\lucius\words.txt`. Each line maps a name to ways the recognizer tends to mishear it:

```text
Claude Code = cloud code, cloud coden, klod kod
```

A correction applies only when it matches exactly after a word that introduces a name (`buka`, `tutup`, `ke`, `di`, `pakai`, `cari`, `chat`, and similar). Names of open apps and the person in an open Discord chat are recognized without a list.

### Diagnostics and voice recordings

- `%APPDATA%\lucius\timing.jsonl` — one line per command with route (`local` or `agent`), timings in milliseconds, tool steps, and failure reasons. The file stays on your PC and is kept below about 256 KB.
- Say or type `simpan rekaman suara` to keep the last 30 microphone clips in `%APPDATA%\lucius\clips` with their transcripts. This is off by default and never records while the microphone is off. `stop simpan rekaman suara` turns it off; `hapus rekaman suara` deletes the clips.

## Connect your AI or CLI

### Agent presets

Configured shells in `desktop/lucius.toml`:

| Key | Agent | Key | Agent |
| --- | --- | --- | --- |
| `opencode` | OpenCode (default) | `cursor` | Cursor |
| `claude` | Claude Code | `copilot` | GitHub Copilot |
| `codex` | Codex | `qwen` | Qwen Code |
| `gemini` | Gemini CLI | `goose` | Goose |
| `agy` | Antigravity | `droid` | Droid |
| `grok` | Grok | `cline` | Cline |
| `kiro` | Kiro | `dsh` | DSH |

Add your own ACP-compatible CLI with a `[shells.custom]` profile. Every profile can point at its own executable, arguments, desktop mode, and route. See [docs/configuration.md](docs/configuration.md) and [docs/host-protocol.md](docs/host-protocol.md).

### MCP tools for coding agents

Connect a coding agent to Lucius as an MCP server:

```powershell
lucius connect claude-code
lucius connect codex
lucius connect gemini-cli
lucius connect opencode
lucius connect cursor
lucius connect antigravity
lucius connect github-copilot
```

Use `lucius disconnect <host>` to remove the registration. The server exposes six tools:

| Tool | Purpose |
| --- | --- |
| `desktop_observe` | Capture the screen, active window, and UI elements; returns a `state_handle` |
| `desktop_act` | Run a validated action, update, or workflow against a fresh `state_handle` |
| `overlay_annotate` | Draw or clear visual annotations without clicking |
| `session_status` | Read session state, look up a result, or take a HUD command |
| `session_resume` | Resume an ordinary paused or stopped session |
| `session_stop` | Stop the active session |

Modern MCP clients start with `desktop_observe`. It returns a `state_handle` that must be passed to `desktop_act` and `session_status`; calls without one are rejected on purpose so the agent cannot act on a stale view. Actions such as `launch_app`, `open_url`, `close_app`, and `focus_window` can also be requested directly through semantic actions, with local policy checks still in force.

Lucius uses modern MCP (`2026-07-28`) with `server/discover` and request metadata, and keeps compatibility with older clients.

### CLI and automation

```powershell
# Text-only run of a single prompt through the configured agent
.\target\release\lucius.exe run --text-only --prompt "17 + 25"

# Run with a specific config and workspace
.\target\release\lucius.exe run --text-only --config desktop/lucius.toml --prompt "buka notepad"

# Manage the resident daemon
.\target\release\lucius.exe daemon run --config desktop/lucius.toml
.\target\release\lucius.exe daemon status
.\target\release\lucius.exe daemon stop

# Local checks
.\target\release\lucius.exe self-check
.\target\release\lucius.exe doctor
```

Install the CLI globally with `cargo install --locked --path .`, or drive the daemon over plain stdio MCP with `lucius mcp`. More in [docs/cli-and-tui.md](docs/cli-and-tui.md), [docs/windows.md](docs/windows.md), and [docs/architecture.md](docs/architecture.md).

## How it works

```mermaid
flowchart LR
    Mic["Microphone / text"] --> Widget["Lucius widget (GPUI)"]
    Widget --> Speech["Local speech · Qwen3-ASR · Vulkan"]
    Speech --> Daemon["Lucius daemon"]
    Widget --> Daemon
    Daemon -->|"Fast local commands"| Desktop["Windows desktop"]
    Daemon -->|"Agent task"| Agent["OpenCode / Claude Code / Codex / Gemini / other CLI"]
    Agent -->|"MCP tools"| Daemon
    Daemon -->|"Policy, confirm, observe, act"| Desktop
```

- **Widget** (`desktop-gpui`) — native GPUI window, microphone control, agent switching, and session status.
- **Speech** (`desktop/speech.py`) — local Qwen3-ASR transcription through `transcribe-cpp` on Vulkan.
- **Daemon** (`lucius.exe`) — single local authority for routing, policy, observations, HUD, desktop actions, and session state.
- **Agent shells** — installed CLIs launched over ACP (or their native integration) with the rules from `desktop-gpui/src/rules.md` written into the workspace.
- **Desktop control** — [DeskDive](https://github.com/lymvista/DeskDive) capture, input, observation, and verification with Lucius policy on top.

The widget's workspace lives in `%APPDATA%\lucius\workspace` and holds the agent rules, lean Claude Code settings, the selected model, and `opencode.json`. Rules shared by every agent live in `CLAUDE.md`, `AGENTS.md`, and `GEMINI.md`.

### Widget overrides

| Setting | Effect |
| --- | --- |
| `--config <path>` or `LUCIUS_CONFIG` | Use another config instead of `desktop/lucius.toml` |
| `LUCIUS_BIN` | Use another `lucius.exe` instead of the one found next to the project or in `target/` |
| `LUCIUS_SPEECH_LANGUAGE` | Speech language code, default `id`. `auto` lets the model detect it. Local shortcuts understand Indonesian and English only. |

## Privacy and safety

| Path | Leaves this computer? |
| --- | --- |
| Local speech recognition | No — audio is transcribed locally |
| Direct commands and local app control | No |
| Agent prompts and tool calls | Your chosen agent's provider receives the prompt; screen images or elements are sent only when the agent observes the desktop |
| Telemetry / crash reports | None |
| Timing log, clips, transcripts | Local files under `%APPDATA%\lucius` |

Desktop actions pass through the local daemon and its policy layer regardless of which AI or CLI is selected. The widget does not auto-approve Antigravity's own shell and file operations. Set `LUCIUS_AGY_AUTO_APPROVE=1` yourself to allow them. Protected actions still require local review.

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| Widget says another Lucius is already running | Run `.\target\release\lucius.exe daemon stop`, then try again. |
| Widget cannot start `lucius.exe` | Run `cargo build --release --locked` in the repository root, or set `LUCIUS_BIN`. |
| Speech does not start | Run the three commands in [step 2](#2-set-up-local-speech-once) from the repository root. The widget expects `target/speech/Scripts/python.exe` and a downloaded model. |
| Not enough GPU memory | Download the 0.6B model and remove the 1.7B one from your Hugging Face cache. |
| Speech ignores you | Very quiet clips are dropped on purpose. Raise the microphone level. |
| English sentences are misheard | The recognizer runs in Indonesian mode with English app names. Type the command instead. |
| A name is always misheard | Add it to `%APPDATA%\lucius\words.txt` (see [Teach Lucius names](#teach-lucius-names)). |
| Default agent fails | Check that `opencode models` lists `opencode/deepseek-v4.1-flash-free`. |
| Anything else | Run `lucius.exe doctor` and `lucius.exe self-check`, then read `%APPDATA%\lucius\timing.jsonl`. |

## Development

```text
src/            Rust daemon, CLI, MCP server, policy, desktop backends
desktop-gpui/   Native Windows widget (separate Cargo project)
desktop/        Widget config, speech worker, Python requirements
tests/          Integration suites
docs/           Reference documentation
engine/         Python model engines (dexter, grounder, vlx)
scripts/        Installers
```

Run the same checks as CI before you open a pull request. Tests use [cargo-nextest](https://nexte.st).

```powershell
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo nextest run --locked --profile ci
cargo test --locked --doc
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the contribution tracks and [GOVERNANCE.md](GOVERNANCE.md) for platform priorities.

## Documentation

- [Architecture](docs/architecture.md)
- [Configuration](docs/configuration.md)
- [CLI and TUI](docs/cli-and-tui.md)
- [Host protocol and MCP](docs/host-protocol.md)
- [Windows notes](docs/windows.md)
- [Session events](docs/session-events.md)
- [Benchmarks](docs/benchmarks.md)
- [Security](SECURITY.md)
- [Accessibility](ACCESSIBILITY.md)

## License

Lucius is released under **MIT OR Apache-2.0** — see [LICENSE](LICENSE) / [LICENSE-MIT](LICENSE-MIT) for MIT and [LICENSE-APACHE](LICENSE-APACHE) for Apache-2.0. Copyright © 2026 luciaans and awe. Third-party protocol credits and upstream notices are kept in [NOTICE](NOTICE) and [THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES).
