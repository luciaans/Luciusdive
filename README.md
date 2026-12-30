# Lucius

Lucius uses [DeskDive](https://github.com/lymvista/DeskDive) for desktop control. The native [GPUI](desktop-gpui) widget shows the session state, takes voice or typed commands in Indonesian and shows replies to questions.

## Desktop setup

Windows only. Install Rust and Claude Code, the default agent. Sign in to it once by running `claude`. Other agent CLIs are optional. Do the speech setup below, then run these commands from this checkout:

```sh
cargo build --release --locked
cargo run --release --locked --manifest-path desktop-gpui/Cargo.toml
```

The widget attaches to the native Rust daemon or starts one using [desktop/lucius.toml](desktop/lucius.toml). It stops only the daemon it started. It refuses agent commands on a daemon it did not start, because agents there run without the widget's rules and tool limits. Run `lucius daemon stop` and try again to let the widget start its own. **Daemon ready** means the local engine is available. DeskDive handles configured aliases locally and routes other requests to the selected agent. The widget uses Claude Code by default.

Type or say "pakai codex", "pakai gemini" or "use agy" to switch agents; each agent CLI uses its own signed-in account. When a task is running, say "stop" or "Lucius, <new command>" to interrupt it. Other speech is ignored. Through `agy`, the widget requests Gemini Helium Low. Set `LUCIUS_AGY_MODEL` before launch to override this choice.

The widget enables `LUCIUS_AGY_AUTO_APPROVE` for its daemon. Antigravity can approve its own shell and file operations during a prompt. Native DeskDive checks still apply to desktop actions through its MCP tools.

A new command resumes an ordinary paused or stopped session. DeskDive still requires local review for protected actions.

The microphone button transcribes locally with Qwen3-ASR through `transcribe-cpp`, on the GPU through Vulkan. Set it up once with [uv](https://docs.astral.sh/uv/). The last command downloads the model, which [desktop/speech.py](desktop/speech.py) then loads offline:

```powershell
uv venv target/speech --python 3.12
uv pip install --python target/speech -r desktop/requirements.txt
target/speech/Scripts/python.exe -c "from huggingface_hub import hf_hub_download as d; d('handy-computer/Qwen3-ASR-1.7B-gguf', 'Qwen3-ASR-1.7B-Q8_0.gguf')"
```

That model needs about 2.4 GB of video memory. With less, download `Qwen3-ASR-0.6B-Q8_0.gguf` from `handy-computer/Qwen3-ASR-0.6B-gguf` instead (about 1.1 GB, more mistakes). When both are there, the widget uses 1.7B.

To teach it a name, edit `%APPDATA%\lucius\words.txt`. Each line is `Name = misheard, misheard`, for example `Claude Code = cloud code, cloud coden`. The next command already uses it. The name makes the recognizer expect it. A misheard form is replaced only when it matches exactly and follows a word that leads to a name, such as `buka`, `tutup`, `ke`, `di`, `pakai`, `cari` or `chat`. A one-word form must also end the sentence or stand before `di`. A form listed under two names is ignored. App names from open windows and the person in an open Discord chat are expected without a list.

One click on the microphone turns listening on until you turn it off with a second click or Escape. It transcribes in the first pause, and the words decide how long the silence must last: 0.6 seconds for a command nothing can follow, such as "buka discord", 1.5 seconds when the sentence stops in the middle, such as "kirim halo ke", and 0.8 seconds otherwise. It listens again when the command ends. While it is on, any speech it hears can become a command, except fillers and single stray words. Commands get no reply unless they fail. Questions get an answer.

With Claude Code selected, the widget keeps one `claude` process open between commands, so it starts faster and remembers the last ones. It restarts after 15 commands, 10 idle minutes, a cancel or a model change. Say or type "pakai haiku", "pakai sonnet", "pakai opus" or "model fable" to change the Claude model, and "model default" to go back to the one in your Claude Code settings. The choice is kept. That process can only use the tools of `lucius mcp`.

The widget runs these commands without a model. Anything else goes to the agent.

- `buka <app>`, `open <app>`, `tutup <app>`, `close <app>` for an installed app whose Start menu name matches unambiguously.
- `ketik <text>`, `simpan`, `undo`, `redo`, `pilih semua`, `salin`, `tempel` in the app in front, and `tab baru`, `tutup tab` in browsers and File Explorer. They never press Enter.
- `cari <words> di youtube` or `di google`, also as `buka youtube terus cari <words>`. It opens the results.
- `cari <name> di discord` and `kirim <message> ke <name> di discord`. It sends only to a direct message with exactly that name, never to a channel.

Each command adds a line to `%APPDATA%\lucius\timing.jsonl` with its text and times in milliseconds: `endpoint_ms` (silence before it was sent), `stt_ms`, `route` (`local` or `agent`), `first_tool_ms` and `first_act_ms` (from the start of the command), `command_ms`, `total_ms` (from the end of your voice), and `why` (the failure reason, when a command failed), `steps` (each tool call and its time). The file stays on this PC and below about 256 KB.

To compare what you said with what was heard, say or type "simpan rekaman suara". The last 30 microphone clips are then kept in `%APPDATA%\lucius\clips`, each with its transcript, including talk that was ignored. This is off by default and never records while the microphone is off. "stop simpan rekaman suara" turns it off and "hapus rekaman suara" deletes the clips.

Run `cargo test --locked --manifest-path desktop-gpui/Cargo.toml` to test the widget. Run `cargo install --locked --path .` to install the CLI separately.

## Rust agent

The reference below is adapted from DeskDive. Screenshots and measurements describe the upstream agent and exclude the widget window.

### Four ways to use Lucius

![Two ways to connect coding agents to Lucius: inbound stdio MCP vs outbound foreground agent_shell CLIs](assets/deskdive-agent-flow.png)

1. **Give your coding agent desktop tools over MCP**: `lucius connect claude-code` (also `codex`, `opencode`, `cursor`, `antigravity`, `github-copilot`; 6 stdio tools and `workflow_v1` up to 12 steps with per-step admission).
2. **Launch an installed foreground agent from Lucius**: configure `agent_shell` across 14 named CLIs + `custom` (each CLI keeps its own auth and permissions; see [docs/host-protocol.md](docs/host-protocol.md#host-and-preset-compatibility-notes) for per-CLI notes).
3. **Run locally with Ollama**: route `brain` to `http://127.0.0.1:11434`, set `max_session_micro_usd = 0` to block metered cloud calls, and keep default local `motor`/`verify` ([local-first](https://deskdive.dev/local-first/) · [cost caps](https://deskdive.dev/skydive-cost-math/)).
4. **Live voice, annotations, or Guide mode**: highlight targets on screen without clicking a thing (`Guide` never clicks unless you switch modes).

| Mode / policy | Behavior | Boundary |
| --- | --- | --- |
| `Standard` | Prompts for risky steps via local HUD `Confirm` | Default; MCP cannot approve `Confirm` |
| `Reduced` | Skips prompts for routine edits | Explicit rules, denials, protected entry stay active |
| `Unattended` | Also skips built-in high-impact prompts | Local startup only; pause disarms to `Standard` |
| `Guide` | Observation and visual annotations only | Zero input injection until mode changes |
| `Watch` | Passive condition checks (default off) | Pause can leave `Watch`/recording active until stopped |

---

## Upstream measurements across 4 desktop environments

![Lucius official release binary sizes and native platform timings](assets/deskdive-benchmarks.png)

Official stripped release binaries span **`14.8-19.5 MiB`** across Linux, macOS, and Windows, all below the `25 MiB` ceiling.

| Platform | Binary size | Measured highlights | Current scope |
| --- | --- | --- | --- |
| **Linux X11** | `18.51 MiB` | `5.74 ms` 1080p capture, `10.74 ms` Stop ack | Full capture, input, HUD, and local Confirm |
| **Linux Wayland** | `18.51 MiB` | KWin `ScreenShot2` `21.24 ms`, Sway `1.0-1.5x` scaling | Capture-only; native input pending hardware pass |
| **macOS Apple Silicon** | `14.80 MiB` | `5.6-10.6 ms p50` takeover, `60.7 ms` Vision OCR | Native capture and scaling; USB HID pending |
| **Windows x64** | `19.50 MiB` | `2.6 ms` Escape release, `69.1 ms` UIA focus check | Native capture and input; hardware details in docs |

Complete build matrices, test suites, and hardware-gated limits: [docs/benchmarks.md](docs/benchmarks.md) · [inside-lucius](https://deskdive.dev/inside-deskdive/).

---

## Architecture

![Lucius four-layer architecture](assets/deskdive-how-it-works.png)

Lucius keeps safety checks outside the model. Every request from the UI, CLI, MCP host, or foreground agent passes through a single local daemon that enforces permissions and local `Confirm` gates before routing to interchangeable models and native OS backends. See [docs/architecture.md](docs/architecture.md).

---

## Safety and data boundary

| Command / mode | What leaves this computer | Destination |
| --- | --- | --- |
| `lucius self-check` | Nothing (strictly offline local checks) | Local machine |
| `doctor` / `doctor --auth` | Unauth probes / auth HTTP catalog + WS handshakes (no media) | Configured endpoints |
| Local `Ollama` on `127.0.0.1` | Nothing leaves device (LAN hosts DO leave device) | Loopback `127.0.0.1` |
| Cloud HTTP / Realtime APIs | HUD-excluded frames, prompts, optional mic audio | Configured provider URL |

No built-in analytics or crash uploader. Full data-flow matrix, `zeroize` limits, and operational logging guarantees: [SECURITY.md](SECURITY.md) · [what-leaves-your-computer](https://deskdive.dev/what-leaves-your-computer/).

---

## Lucius vs OpenAI Skydive

| Dimension | Lucius | OpenAI Skydive |
| --- | --- | --- |
| License | `MIT OR Apache-2.0` | Proprietary |
| Models | Any local or cloud model across 5 roles | OpenAI models only |
| Platforms | Linux (X11 & Wayland), macOS, Windows | macOS & Windows ChatGPT app (no Linux) |
| Interfaces | 8-lang TUI, 18/19 CLI (`--json`), MCP, `agent_shell` | Consumer desktop app UI |
| Distribution | Single binary (`<= 25 MiB`), BYO keys or local | Subscription tier (see dated pages) |

Dated pricing, regional access, and tradeoff notes: [comparison](https://deskdive.dev/openai-skydive-alternative/) · [cost math](https://deskdive.dev/skydive-cost-math/) · [EEA/UK/CH](https://deskdive.dev/openai-skydive-alternative-eu-uk/).

---

## FAQ

- **Do I need a GPU or paid API key?** No. `self-check`, `doctor`, and default `motor`/`verify` run without CUDA; local `Ollama` works offline on loopback.
- **Does Lucius replace my coding agent?** No. Hosts launch `lucius mcp` keeping their providers intact, or Lucius launches an installed CLI. See [docs/host-protocol.md](docs/host-protocol.md#host-and-preset-compatibility-notes) for per-CLI compatibility.
- **What works on Wayland, macOS, and Windows?** X11 is full-featured; Wayland is capture-only pending hardware verification; macOS and Windows run natively with documented hardware-gated items in [docs/benchmarks.md](docs/benchmarks.md).
- **What data leaves my computer?** Only `127.0.0.1`, `::1`, and `localhost` stay on device; LAN and cloud providers receive configured payloads. See [what-leaves-your-computer](https://deskdive.dev/what-leaves-your-computer/).
- **Can MCP approve Confirm or override Unattended?** No. `Confirm` requires a local HUD click. `Unattended` can skip built-in high-impact prompts when chosen at local startup, while denials and protected entry remain active.

---

## Documentation and community

- **Guides**: [Architecture](docs/architecture.md) · [Configuration](docs/configuration.md) · [CLI &amp; TUI](docs/cli-and-tui.md) · [Host Protocol](docs/host-protocol.md) · [Realtime](docs/realtime.md) · [Session Events](docs/session-events.md) · [Benchmarks](docs/benchmarks.md) · [macOS](docs/macos.md) · [Windows](docs/windows.md) · [Wayland &amp; X11](docs/wayland.md)
- **Web & AI**: [deskdive.dev](https://deskdive.dev/) · [v0.5.0 Note](https://deskdive.dev/notes/v0-5-architecture/) · [Privacy](https://deskdive.dev/what-leaves-your-computer/) · [`latest.json`](https://deskdive.dev/latest.json) · [`llms.txt`](https://deskdive.dev/llms.txt) · [`SKILL.md`](skills/lucius/SKILL.md)
- **Community**: [Discussions](https://github.com/luciaans/Lucius/discussions) · [CONTRIBUTING.md](CONTRIBUTING.md) · [GOVERNANCE.md](GOVERNANCE.md) · [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) · [ACCESSIBILITY.md](ACCESSIBILITY.md) · [SECURITY.md](SECURITY.md#current-signing-and-audit-status) · [NOTICE](NOTICE) · [`MIT`](LICENSE-MIT) OR [`Apache-2.0`](LICENSE-APACHE)


---

## Star History

If Lucius saves you time or helps your agents work across the desktop, consider starring the repository.

<a href="https://www.star-history.com/#luciaans/Lucius&amp;Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=luciaans/Lucius&amp;type=Date&amp;theme=dark">
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=luciaans/Lucius&amp;type=Date">
    <img alt="Star History Chart" src="https://api.star-history.com/svg?repos=luciaans/Lucius&amp;type=Date">
  </picture>
</a>
