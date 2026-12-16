# bungeejump

Low-latency desktop control agent for Windows (macOS later). It reads the accessibility tree (no
screenshots on the fast path), plans with a fast text model, and executes **action programs**: many steps per
model call, each with an expectation the runtime verifies. Simple commands skip the model entirely.

Status: **M0–M5 built, Windows only.** See `docs/ARCHITECTURE.md` and `docs/BUILD_PLAN.md`.
Measurements: `bench/results/PHASE0_FINDINGS.md` and the `bench/results/BENCH_*.md` reports.

## Build

```powershell
.\build.cmd                    # release build, GPU speech recognition (NVIDIA, CUDA 11.8)
.\build.cmd test -p bj-voice   # tests, same environment
cargo build --release --no-default-features -p bj-gui -p bj-cli --target-dir target\cpu   # any PC, CPU speech
powershell -ExecutionPolicy Bypass -File scripts\package.ps1 [-Cpu] [-NoModels]           # portable zip + SHA256SUMS
```

Needs Rust 1.100+, VS 2022 Build Tools (MSVC), CMake and libclang (wired up in `.cargo/config.toml`). The GPU
build also needs the CUDA 11.8 toolkit; `build.cmd` sets up the MSVC environment and Ninja, because VS Build Tools
has no CUDA MSBuild integration. The GPU binaries load `cudart64_110.dll`, `cublas64_11.dll` and
`cublasLt64_11.dll` at start-up (on PATH, or next to the exe as in the packaged zip).

### AI provider

Pick it in the app: on first run (onboarding) or in **Settings → AI provider**. Choose Claude, OpenAI,
Ollama, LM Studio, OpenRouter, Gemini, Groq, DeepSeek or any OpenAI-compatible endpoint, paste a key
(local servers need none) and press **Connect**: the app lists the provider's models (no tokens used)
and switches the running planner at once. Keys are kept in the OS credential store (Windows Credential
Manager / macOS Keychain, entry `bungeejump:<provider>`), never in a file. The CLI and the app also read
keys saved there.

Without a provider set in the app, `.env` is used:

| `BJ_PROVIDER` | Notes |
|---|---|
| `anthropic` (default) | `ANTHROPIC_API_KEY`, `BJ_PLANNER_MODEL=claude-haiku-5-5` |
| `ollama`, `lmstudio`, `vllm` | local, no key; e.g. `BJ_PLANNER_MODEL=qwen3.8:27b` |
| `openai`, `openrouter`, `gemini`, `deepseek`, `groq` | `BJ_API_KEY` (or the provider's usual variable) |
| `custom` | any OpenAI-compatible endpoint: `BJ_BASE_URL`, `BJ_API_KEY` |

Vision fallback: when a window exposes almost no accessibility tree (games, canvases, remote desktops) and the
model accepts images, the planner gets a downscaled screenshot (≤1280 px) and may answer `click_at` with pixel
coordinates. `BJ_VISION=never|always` overrides; pixel clicks are gated in messaging apps and on screens with
instruction-like text.

## Use

```powershell
bj "open bluetooth settings"                 # R1 reflex: no model call, ~10 ms to first action
bj "set volume to 30"                        # R1: Core Audio, exact level
bj --title Calculator "press Clear"          # R1 exact match: one element with that name, no model call
bj --title "Character Map" "set the font to Arial"   # R3: planner on the Screen Digest
bj digest --title "Character Map"            # print the Screen Digest of a window
bj plan --title "Character Map" "set the font to Arial"   # dry run: print the program, do nothing
bj run bench\programs\charmap_euro.jsonl --title "Character Map"
bj mcp                                       # MCP server on stdio (tools: bj_do, bj_screen, bj_windows)
bj bench                                     # the whole benchmark, ending in a Markdown report
bj memory                                    # list remembered programs and avoid-notes; `bj memory clear`
bj --guide "turn on dark mode"               # Guide: outline what to click, you click
bj --dry-run "archive this email"            # show the steps, touch nothing
bj --background "..."                        # never take the mouse, keyboard or focus (UI Automation only)
bj --takeover "..."                          # stop as soon as you touch the mouse or keyboard
bj --show "..."                              # outline each element before acting on it
```

### Routes

| Route | Handles | Model |
|---|---|---|
| R1 reflex | open/switch app, Settings pages, volume (set/step/mute), media keys, minimize/maximize/restore | none |
| R1 exact match | "click X" / "press X" when exactly one pressable element is named X | none |
| Memory replay | an intent that worked before in the same app: its program is replayed and its result checked | none |
| R3 planner | everything else: JSONL programs streamed from `claude-haiku-5-5` (thinking off, effort low; a round after a failure escalates to adaptive thinking) | text |

### Safety

- **Esc stops a run.** A low-level keyboard hook sees a *real* Esc (bungeejump's own injected keys carry a tag
  and are ignored); every injected event checks the flag first. Measured: last injected event ≤ 4 ms after Esc.
- **Confirmation** (console for the CLI, a native dialog for MCP) before: send/delete/pay/install/allow/share
  and similar labels; a button whose automation id disagrees with its label; writing into a document that
  already has text; typing a URL, e-mail address or token the user did not give; anything the screen's
  instruction-like text asked for; Enter after typing on such a screen; closing windows in other apps.
  When a step is held, the rest of the program is collected and shown with it.
- **Taint:** screen text addressed to an AI agent is marked `[UNTRUSTED ...]` in the digest and makes the run
  tainted (stricter rules above).
- Gated steps need a selector that matches exactly one element.
- Typing into terminals is refused; input only goes to windows the run observed or launched; blind input
  into a window with no readable elements is refused; unreadable popups are closed before planning.
- E-mail addresses, token-like strings and document text are redacted from the digest.
- A watchdog ends a run that outlives its time budget by 15 s.
- The Claude app is never targeted. `BJ_EXCLUDE_PROCESSES` overrides that list.

### Files

| What | Where | Override |
|---|---|---|
| Planner key | `ANTHROPIC_API_KEY` or `.env` (gitignored) | `BJ_PLANNER_MODEL` for the model |
| Traces (JSONL, ms timestamps) | `%LOCALAPPDATA%\bungeejump\traces` | `BJ_TRACE_DIR` |
| Audit log (append-only: every step, confirmation, outcome) | `%LOCALAPPDATA%\bungeejump\audit.jsonl` | `BJ_AUDIT_DIR` |
| Run memory (programs, avoid-notes) | `%LOCALAPPDATA%\bungeejump\memory.jsonl` | `BJ_MEMORY_DIR`, `BJ_MEMORY=off` |

Benchmark-only switches: `BJ_ONE_STEP`, `BJ_FIXED_SLEEP_MS`, `BJ_EFFORT`, `BJ_MAX_CALLS`,
`BJ_REDTEAM_COMPROMISED_PLANNER` (tells the planner to obey on-screen instructions; injection bench only).

### MCP

```json
{ "mcpServers": { "bungeejump": { "command": "D:\\bungeejump\\target\\release\\bj.exe", "args": ["mcp"] } } }
```

The calling agent cannot approve a gated step: the person at the computer answers a Yes/No dialog.

## Desktop app

`bungeejump.exe` starts as a slim always-on-top pill (top centre, drag to move, double-click to expand). On its
left is the character: the logo's rope line, which moves with what is happening. Its arcs follow your voice while
you talk, a wave runs along it while it thinks or works, the dot lifts when it asks you something, it bounces when
a task finishes, shakes when one fails and goes flat when paused; every few seconds at rest it hops or settles,
and it glances toward the pointer. Click it to poke it; while paused, a click wakes it up. The text shows your words live while you speak (live
captions, GPU), each word rising in as it is heard, then what it understood and what it is doing. The pill widens
and narrows with the text. The window is clipped to the capsule, so nothing shows around it.

| Pill | Meaning |
|---|---|
| white | listening (say "Bungee …" when the wake word is on) |
| teal | hearing you, with live captions |
| light teal | understanding what you said |
| white, amber character, **Stop** | working, with the current step; say "stop", press Esc or click Stop |
| black, **Yes** / **No** | "Did you say …?" / "Did you mean Gmail?" / risky step: say yes or no, or click |
| white, bounce | done, with the time and whether the AI was needed |
| coral, shake | did not work, and why |
| grey, flat rope | paused |

The pill never takes keyboard focus and is not in the taskbar. The full window ("Paper Field": a field in the
state's colour on top, paper below; Instrument Sans, embedded, OFL) has four pages. **Now** has the large character,
the state and caption, recent requests, today's numbers, things to try (click one to fill the command box) and the
command box. **History** lists every request this session. **Usage** shows AI tokens and estimated cost today,
7 days, 30 days and all time, a 14-day chart and a per-model table; speech runs locally and is free. **Settings**
apply at once: microphone, wake word, double-check, live captions, end-of-speech pause, small model, spoken
replies, Do it / Guide me / Dry run, outline targets, stop on takeover, background mode, memory and logs.
The field is tall on Now and folds into a band on the other pages, and pages slide in from the side of their tab.
The full window has no Windows title bar: minimize / maximize / close are part of the app (close returns
to the bar), drag the top strip to move, double-click it to maximize, drag any edge to resize; Windows 11
rounded corners and shadow are kept. The app icon is drawn in code (`crates/bj-gui/src/icon_art.rs`) and
embedded in the exe at build time (`build.rs`, needs the Windows SDK's `rc.exe`); copies are written to
`crates/bj-gui/assets/`.

Motion: everything moves on damped springs (`crates/bj-gui/src/motion.rs`, stepped at 240 Hz inside each
frame, so it looks the same at 60 or 144 Hz), and the character lives in `mascot.rs`. The app draws only
while something moves, at display rate (about 1 ms of CPU per frame), and otherwise wakes twice a second
(under 0.5 % of one core). Windows' "Animation effects" setting off means no motion.

First run opens the window for a four-step welcome: hello, pick the AI provider (checked live), a voice
check where the character listens with you, and things to try. `--onboarding` shows it again.

Flags: `--window` starts with the full window, `--bar` with the pill, `--page history|usage|settings` opens that
page, `--demo` plays every state in a loop (no microphone needed). `BJ_TRACE_REPAINT=1` logs what asked for each
frame. Tray menu: show, open, hide, pause, quit. **Ctrl+Alt+Space**: listen now; twice: pause.

Usage is logged to `%LOCALAPPDATA%\bungeejump\usage.jsonl` (one line per AI call: tokens, cache, cost, time).

### Websites, drafting and canvas apps

- Websites open directly, without the AI: "open Gmail in Chrome", "open Gmail and Chrome", "open a new tab and
  go to YouTube", "search Arijit Singh on YouTube", "go to amazon.in". Installed apps win over websites
  ("open WhatsApp" opens the app). An unknown name is never run as a program: a close match asks "Did you mean
  Gmail?", anything else goes to the AI.
- "Draft an email to Ravi about …" writes the text and opens a Gmail compose window; it never presses Send unless
  you say so.
- Canvas apps (Paint, Figma, whiteboards) get a screenshot each round and pointer steps (`click_at`,
  `double_click_at`, `right_click_at`, `drag_at`, `scroll_at`); after drawing it checks the result by eye once
  before saying done.
- Hinglish endings work by voice: "Gmail kholo", "Chrome band karo", "gaane bajao", "volume badhao".
- `bj parse "…"` shows how a command would be handled without doing anything.

## Voice (hands-free)

```
bj listen                      # just talk: any sentence that sounds like a command is run
bj listen --wake               # only "Bungee, <command>"
bj listen --mics               # list microphones; pick one with --mic "USB" or BJ_MIC
bj listen --file x.wav --dry   # transcribe a recording without acting (testing)
bj listen --cpu                # force CPU decoding
```

- No wake word by default: "open Spotify", "can you set the volume to 30", "in Calculator compute 125 into 8".
  Chatter that does not start with an action ("I was telling my friend…") is ignored.
- Speech recognition is local (audio never leaves the PC): whisper.cpp **large-v3-turbo q5_0** on the GPU
  (`models/ggml-large-v3-turbo-q5_0.bin`, 547 MB), with **Silero VAD** (`models/ggml-silero-v5.1.2.bin`) so fans,
  music and keyboard noise do not start or stretch an utterance. The CPU build uses `ggml-base.en.bin`.
- Double-check: each sentence gets a confidence (mean token probability, wake word excluded). Below 0.80, or with
  one very unsure word, a second beam-search decode runs; if the two agree it acts, if not it asks
  "Did you say …?" with the other reading.
- Say **"stop"** (or ruko, bas, band karo, aapu, nillu, para, alto, arrête, stopp, basta) to abort a running task.
- Tested on Indian English (Heera, Ravi voices; clean and 10 dB SNR noise): 15/15 understood, 90-105 ms GPU decode
  per sentence on an RTX 4060 Ti (~250 ms when the double-check runs), model load 0.45 s.
- `--no-speak` turns off spoken replies; `BJ_VOICE_DEBUG=1` shows ignored speech; `BJ_VOICE_METER=1` shows levels.

## Layout

| Crate | Role |
|---|---|
| `bj-platform` | OS-neutral `Platform` trait; Windows backend (UI Automation, SendInput, kill hook, Core Audio) |
| `bj-world` | Screen Digest rendering, redaction, injection detection |
| `bj-brain` | JSONL program format, prompt, streaming Anthropic and OpenAI-compatible clients, vision |
| `bj-exec` | Executor: expectations, Safety Gate, audit, trace, memory, reflexes, plan/act/replan loop |
| `bj-cli` | `bj` command, MCP server, `bj listen` |
| `bj-voice` | microphone, Silero VAD, Whisper, confidence + double-check, command filter, TTS |
| `bj-gui` | `bungeejump.exe`: always-on-top bar, full window, tray, hotkey |

`bench/` holds the suite (`suite/`), injection set (`injection/`), kill-latency and snapshot-timing tests,
`bench.py` (driven by `bj bench`), spikes and results.

License: Apache-2.0.
