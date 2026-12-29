# Lucius

Lucius uses [DeskDive](https://github.com/lymvista/DeskDive) for desktop control. The React widget displays the session state, local speech transcript and replies in the supplied Glyph Mound interface.

## Desktop setup

Install Node.js 24, Rust and Antigravity CLI. Sign in with `agy login`. Run these commands from this checkout.

```sh
npm ci
npm start
```

The widget attaches to the native Rust daemon or starts one using [desktop/lucius.toml](desktop/lucius.toml). It stops only the daemon it started. **Daemon ready** means the local engine is available. DeskDive handles configured aliases locally and routes other requests to the selected agent. The widget requests Gemini Neon XHigh through `agy` by default when starting a daemon. Set `LUCIUS_AGY_MODEL` before launch to override this choice.

The widget enables `LUCIUS_AGY_AUTO_APPROVE` for its daemon. Antigravity can approve its own shell and file operations during a prompt. Native DeskDive checks still apply to desktop actions through its MCP tools.

Drag the header to move the widget. Type a command and press Enter, or click the microphone to record in Indonesian. After 0.8 seconds of silence, the widget sends the recording for local transcription. Click the square to send sooner or press Escape in the widget to discard the recording. During execution, click the square to stop the command. A new command resumes an ordinary paused or stopped session. DeskDive still requires local review for protected actions.

On Windows, local speech-to-text for the widget microphone button uses Python 3.13 + `faster-whisper` (run once; ~145 MB model download):

```powershell
py -m venv target\speech
target\speech\Scripts\python.exe -m pip install faster-whisper==1.2.1 av==16.1.0
target\speech\Scripts\python.exe -c "from faster_whisper import WhisperModel; WhisperModel('base',device='cpu',compute_type='int8')"
```

Run `npm test` to verify the Electron UI-only DeskDive client. Run `cargo install --locked --path .` to install the CLI separately.

## Rust agent

The reference below is adapted from DeskDive. Screenshots and measurements describe the upstream agent and exclude the Electron window.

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
