# bungeejump — Architecture v0.2 (post-review)

> Real-time, voice-or-text screen-control agent for **Windows and macOS**, on any PC from a CPU-only laptop to a 24 GB GPU desktop.
> **Goal:** the lowest whole-task time and time-to-first-action we can measure on a **published Windows task suite** (55 tasks, see BUILD_PLAN §Eval), with a stated number of model calls per task.
> **Claim discipline:** OpenAI Skydive's roughly 2 minutes is on OSWorld 2.1. Nothing here can run OSWorld 2.1 on Windows yet. We never write "beats Skydive". Until a comparable task set exists, the claim is "X s median on our suite, with Y model calls per task". Skydive is cited with its benchmark named, never compared directly.
> Research basis: `reports/Bungeejump low latency agent design.md`, `reports/OpenAI Skydive open source alternatives.md`. Review applied: `docs/REVIEW_FABLE.md`. Measured local data: `bench/results/PHASE0_FINDINGS.md`.
> Tags: **[verify]** = from engineering knowledge, not from the research notes. Needs a spike before the design depends on it.

## Changelog v0.1 to v0.2

| Change | Why (review ID) |
|---|---|
| Header goal rewritten; claim-discipline note added | Header edit, section 1 |
| Skills: promotion rule (2 verified runs), gate, demotion; no auto-compile of every run | C12 |
| Speculation made invisible, with a prefix-warming token budget | Section 6 edit list |
| Binary claim reduced to "core under 30 MB; voice and model packs downloaded"; UI-process watchdog added | Section 1 verdict, C8 |
| Stable IDs: `RuntimeId` plus `AutomationId` chain, monotonic, no bounds or name hash; `find_in_list` for virtualised lists | C5 |
| UIA event hygiene; Chromium/Electron accessibility activation | E6, E5, Phase 0 finding 2 |
| Frames cut from the MVP: single-window grab only; no ring buffer, DXGI or 30 fps; own windows excluded from capture | C9, C4 |
| Settle: expectation first, tile hash, animated-region masking | C7 |
| Coverage: text-agreement metric instead of area | C7 |
| Digest: keyframes, window list, hygiene rules, per-model tree toggle | E7, C2 |
| Action ladder gains clipboard paste and Unicode injection; macro-actions added | E4, E2 |
| Program format replaced by JSONL with `then`/`when`; `risk` removed; selector uniqueness, verify-before-act, idempotency classes | E1, C3, C6 |
| Routing collapsed to three routes plus escalation; budgets of 6 calls and 60 s | E8 |
| Voice: push-to-talk default, sherpa-onnx throughout, modifier-key rule | E3, E10, C8 |
| Tiers: the report's six; free-VRAM probe, quality gate, cloud planner default, no-key behaviour | Section 3 device tiers |
| Safety rewritten: five injection mechanisms, runtime-only risk incl. keys, self-protection, kill-switch redesign, extra default policies | C2, C3, C4, C8 |
| MCP calls pass the Safety Gate; confirmation goes to the human | C11 |
| Platform trait uses neutral operations | E9, C10 |
| Overlay is a native layered window on Windows | E11 |
| New risks added to section 11 | Section 6 edit list |
| New §12 Privacy, §13 Browser path, §14 Licensing | E12, browser path, licensing |
| Decisions recorded: cloud planner is Anthropic (`claude-haiku-5-5` default, Haiku-class for tests), local planning via Ollama | Project owner |

---

## 1. Core thesis

Whole-task time is set by **how many model calls you make**, not by capture or input speed. Model calls take 75–94% of agent time (OSWorld-Human) and fast I/O alone did not shorten tasks (cua-speedrun). Capture is 1–3.6% of task time. So bungeejump aims to win by:

1. **No model when possible.** A reflex path runs built-in intents and promoted skills locally.
2. **Text-first perception.** The screen becomes a compact, incrementally updated **Screen Digest** from the accessibility tree plus OCR on demand. Most steps need no image, so the planner is a fast text model. Vision is the fallback for canvas, games and poorly accessible UIs.
3. **Plans as programs.** The planner emits a short JSONL **action program** with a postcondition per step. The runtime executes it with event-driven waits and replans only when an expectation fails.
4. **Muscle memory, with a gate.** A run becomes a skill only by the promotion rule:
   - Promote after **two** verified runs with the same program shape, or one run plus an explicit user "remember this".
   - Never compile a run that triggered a taint or scope confirmation.
   - Skills run through the same Safety Gate, with per-step expectations and a UI-signature precondition.
   - Embeddings only **propose** a candidate. A deterministic slot parser must confirm the verb and fill the slots.
   - Demote on the first failed expectation. Key skills by app version and UI locale.
   - A user undo within 10 s counts as a failed run.
5. **Act while you speak (invisible speculation).** Partial speech starts read-only work: refresh the digest, resolve the target app, match skills, warm the connection. Speculation never changes window focus or any visible state. Prefix warming has a token budget per utterance (default 2k input tokens). Side effects wait for end-of-turn.
6. **Adaptive to hardware, measured.** A short first-run check plus a running average of real call latencies picks local or cloud per stage.

**Why the order of risks matters.** The riskiest assumption is that a text-only planner returns a valid program in 1–3 s. It is tested first, before any Rust (BUILD_PLAN M0). If no model meets the gate, the design changes (smaller programs, macro-actions or a local planner) before the driver is built.

## 2. System overview

```
┌──── UI process: bungeejump app (Tauri 2, TS UI)  [post-MVP] ──────────────────────────┐
│ Command bar · HUD (confirm/stop/status) · Settings        WATCHDOG: can terminate core │
└───────────────▲──────────────────────────────────────────────────────▲───────────────┘
                │ IPC                                                   │
┌───────────────┴──────────────────────── bj-core (Rust) ──────────────┴───────────────┐
│  Intent (typed; voice later) ─► Scope lock ─► Router                                  │
│                                              ├─► R1 Reflex: built-ins, skills, exact-match rules
│                                              ├─► R3 Planner (text, on digest)          │
│                                              └─► R4 Escalation (vision / frontier)     │
│  Program Executor ◄── JSONL programs ◄── Planner                                      │
│      │  verify-before-act · expectations · settle · cancellation                       │
│  Safety Gate (runtime risk, taint, scope, per-app policy, confirm, kill, audit)        │
│  Platform trait (neutral ops, §3.0)                                                    │
│     Windows: UIA + events + CacheRequest, SendInput, PowerShell/COM, Windows.Media.Ocr, WGC single grab
│     macOS:   compile-only stub this phase (validation path: BUILD_PLAN)         │
│  World Model (live tree cache + settle detector)                                       │
│  Skill Store (SQLite) · Calibration profile · MCP server (stdio, gated)               │
└──────────────────────────────────────────────────────────────────────────────────────┘
   native layered overlay window (Windows, owned by core, excluded from capture)
   ▲ local inference: Ollama (detected)      ▲ cloud: Anthropic adapter (BYO key)
```

- **Size claim:** the core is **under 30 MB**. Voice (ONNX runtime about 15–20 MB **[verify]**, models 10 MB to several hundred MB) and local models are **downloaded packs**, not part of the binary.
- **No Python** in the runtime.
- **Watchdog:** the UI process holds a watchdog that can terminate the core process. Until the app exists, `bj` runs its own supervisor thread with the same powers.
- **Run budget:** default **60 s and 6 model calls** without user contact; then stop and ask.
- **Crates stay split:** `bj-cli` has no voice or Tauri dependencies so the driver builds fast.

## 3. Perception: the World Model

### 3.0 Platform trait (neutral operations)

Defined from operations, not UIA concepts. macOS has no bulk cache request, so the trait must not assume one.

```rust
trait Platform {
    fn snapshot(&self, window: WindowRef, scope: Scope) -> Result<Tree>;   // scoped; backend may cache
    fn subscribe(&self, window: WindowRef) -> Result<EventStream>;          // dirty flags only
    fn resolve(&self, sel: &Selector) -> Result<Resolved>;                  // exactly one element or error
    fn perform(&self, el: ElementRef, verb: Verb) -> Result<Outcome>;      // press, set_value, select, ...
    fn inject(&self, input: Input) -> Result<()>;                           // keys | pointer; tagged as ours
    fn capture(&self, window: WindowRef) -> Result<Image>;                  // single frame, no stream
    fn ocr(&self, image: &Image) -> Result<Vec<WordBox>>;
    fn capabilities(&self) -> Caps;                                         // what this backend can do
}
```

Windows is implemented this phase. macOS gets a compile-only stub plus a CI job (C10).

### 3.1 Live UI tree (accessibility-first)

**Windows (UIA)**
- One dedicated **COM thread** for all UIA calls.
- `CacheRequest` scoped to the foreground top-level window (visible, enabled, named or interactable).
- Subscribe only on the foreground window; resubscribe on foreground change.
- Events are **dirty flags only**: coalesce for 30–50 ms, then re-query the dirty subtree with the `CacheRequest`.
- **Measured (M1 spike C, 2026-12-16):** a property-changed event arrives no sooner than a 1 ms poll (p50 3.3 ms vs 2.8 ms). The MVP therefore **does not subscribe**: expectations poll every 5 ms for the first 150 ms, then every 25 ms. Events stay a post-MVP option for cheap idle waits.
- If the event rate passes 200 per second, drop to polling for that window.
- UIA connection and transaction timeouts about 500 ms so a hung app cannot hang the agent **[verify]**.
- Declare **Per-Monitor-V2** DPI awareness in the manifest. One unit-tested transform per display, including negative coordinates for monitors left of the primary.
- Target windows by **HWND, process and class**, never by title alone (title matching hit the wrong window in Phase 0).
- UWP `ApplicationFrameWindow` hosts content in a child CoreWindow; descend into it.

**macOS (AX)** — design constraint only this phase: `AXUIElement` walk plus `AXObserver`, `AXUIElementSetMessagingTimeout` at 250–500 ms **[verify]**.

**Stable IDs (C5)**

| Rule | Detail |
|---|---|
| Windows key | UIA `RuntimeId` for the element's lifetime. Rebuild key: `AutomationId` + `ControlType` + ancestor chain of `AutomationId`s |
| macOS key | `AXUIElement` equality while alive. Rebuild key: `AXIdentifier` + role path **[verify]** |
| Allocation | IDs (`e12`) are monotonic and never reused within a task |
| Never hashed | Bounds and names (they change on scroll, resize, "notes.txt" to "\*notes.txt") |
| Virtualised lists | Rows recycle containers, so rows are ephemeral. Address them by content with `find_in_list`, not by ID |

**Chromium and Electron activation (E5)**
- Chromium builds its tree lazily. **Measured:** the Claude desktop app (Electron) exposed **16 nodes** until activation.
- On first focus of a Chromium or Electron process: trigger activation (for example `WM_GETOBJECT` with `OBJID_CLIENT`, or querying `Chrome_RenderWidgetHostHWND`), wait for the tree with a 1–2 s timeout once per process, re-measure coverage, and cache a "needs activation" flag per executable.
- macOS: `AXManualAccessibility` for Electron, `AXEnhancedUserInterface` for Chrome (side effects on window animation) **[verify]**.
- Verified by Spike F. The activation call itself is [verify] until Spike F passes.

**Measured cost (Phase 0, Windows 11, cached `find_all_build_cache`)**

| Window | Nodes | Cached p50 |
|---|---|---|
| Notepad | 125 | 54 ms |
| Zed | 96 | 9 ms |
| Settings | 8 | 4 ms |
| Claude (Electron, pre-activation) | 16 | 8 ms |

`CacheRequest` gave a 2–3x speedup over the naive walk. Unscoped dumps elsewhere take 3–26 s, which is why the tree is kept live.

**Pruning:** drop invisible, zero-size and decorative nodes, collapse single-child chains, truncate long text. Virtualised lists are handled by `find_in_list`, not by showing first and last N.

### 3.2 Frames (post-MVP; single-frame only)

- The MVP has **no ring buffer, no DXGI, no 30 fps mode, no persistent stream** (C9). Settle runs on expectation polling (adaptive 5 ms → 25 ms; see spike C).
- One function remains: grab a single WGC frame of a window, for OCR now and vision later.
- **Measured (Phase 0):** xcap full-screen grab 48 ms p50 (too slow for a hot path); WGC first frame 175 ms after session start, readback 2.9 ms; DXGI readback 2.3–18 ms. Re-measure the single-window grab before relying on it. A persistent WGC session is a post-MVP option if grabs prove too slow.
- **Own windows are excluded from capture:** `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` on Windows; `SCContentFilter` exclusion on macOS **[verify]**.

### 3.3 Settle detector

1. **Expectation first.** Every side-effecting step carries a postcondition (`then`). When it matches, execution continues immediately.
2. **Quiet-window fallback** when no expectation exists:
   - Compare frames only within the **target window's rectangle**.
   - Use a **tile hash** (16 px tiles), not a 64x36 dHash, so a checkbox toggle registers.
   - A region changing continuously for over 500 ms is **animated** and is masked.
   - Quiet window starts at 80 ms, learns per app, 1.5 s timeout. Because the MVP has no frame stream, the fallback uses UIA events and a per-step single grab only when needed.
3. **Log the false-settle rate from day one.**

### 3.4 Screen Digest

```
APP Notepad · WIN "notes.txt - Notepad" · FOCUS e7 [edit] "Text editor"
WINDOWS: "notes.txt - Notepad" (fg) | "Explorer" | "Settings"
e3 [menuitem] File   e4 [menuitem] Edit   e5 [menuitem] View
e7 [edit] "Text editor" value="hello wor…(212 chars)"
e9 [button] Close
TEXT(ocr, non-AX regions): none
```

**Hygiene (C2)**
- Include only **on-screen, non-zero-size, unclipped** nodes.
- Strip zero-width and control characters.
- Cap each node's text at **200 characters**.
- Scope to the foreground window (E12).

**Keyframes and deltas (E7)**
- After the first step, send **deltas** (`+e41 [dialog] "Save As"`, `-e9`, `~e7 value=...`).
- Send a fresh full snapshot (**keyframe**) on window change, when a delta exceeds **40%** of the snapshot's size, or after **5** consecutive deltas.
- Include the list of other top-level window titles so the planner can switch apps.
- Per-model **tree-in-prompt toggle** (restored from the report).

**Coverage (C7)**
- Metric: the share of OCR word boxes in the window that fall inside a **leaf** accessibility node whose name or value contains that word.
- Two cheap signals: interactable node count, and the area of the largest unnamed leaf.
- Computed asynchronously once per window state; cached per executable and window class.
- Low coverage (below 0.5), or target absent from the digest, triggers escalation to R4.

### 3.5 OCR and vision on demand
- Native OCR: `Windows.Media.Ocr` (Apple Vision on macOS later). Free and on-device.
- Vision (post-MVP): a native-resolution crop to a grounding model (local Holo3.1 or UI-TARS-1.5-7B, or a cloud computer-use model), coarse then fine. Check each Holo3.1 licence.

## 4. Action layer

**Ladder, cheapest and most robust first**

| # | Rung | Notes |
|---|---|---|
| 1 | Skill, deep link, URL scheme, CLI | `start ms-settings:`, `open -b` |
| 2 | App scripting | PowerShell/COM (Office, Explorer); AppleScript/JXA later |
| 3 | Semantic accessibility actions | Invoke, Value, SelectionItem, ExpandCollapse, ScrollItem (Windows) |
| 4 | **Clipboard paste** for text over about 32 chars | Save clipboard; set text with the formats that exclude it from clipboard history and cloud sync **[verify]**; paste; wait 150 ms; restore. **Never for password fields** |
| 5 | **Unicode key injection** for short text | Layout-independent. If an IME composition is active, use paste |
| 6 | Keyboard shortcuts | Mapped through the foreground thread's keyboard layout, so Ctrl+Z works on AZERTY and QWERTZ |
| 7 | Pointer by coordinate | Last resort; DPI and multi-monitor normalised |

Typing 500 characters drops from seconds to about 50 ms with paste.

**Macro-actions (E2).** Menus are not in the tree until opened, so the planner would guess names. The executor provides verbs that hide the waits, each several low-level steps with internal expectations and no model call:

`menu(path)` · `open_app(name)` · `find_in_list(text)` · `fill_form([{target, text}])` · `save_as(path)`

**Known failure modes (C6)**
- Some apps block `Invoke` until the modal dialog it opens is closed **[verify]**. Run `Invoke` on a worker thread with a **300 ms timeout**; a timeout plus a new window counts as success.
- `ValuePattern.SetValue` often fails to fire input events in web and Electron apps **[verify]**. After `set_value`, **read the value back**. On mismatch: focus, select-all, then paste or type.

### Action program format (JSONL, planner output)

One compact JSON object per line. A line is executable when its newline arrives, so no incremental JSON parser is needed. Expectations are folded into the step as `then`. An optional `when` guard conditions a step. There is **no `risk` field**.

```
{"do":"menu","path":["File","Save As…"],"then":{"appears":{"role":"dialog","name_re":"Save As"}}}
{"do":"set_value","target":{"role":"edit","aid":"1001"},"text":"{filename}"}
{"do":"press","target":{"role":"button","name":"Save"},"then":{"title_re":"{filename}"}}
{"done":{"title_re":"{filename}"}}
```

Rules:
- **Stream-execute only read and navigate steps.** Hold the first step of class write or above until the whole program has arrived and been checked against the scope lock.
- **Selectors** prefer `AutomationId` / `AXIdentifier`, then role plus name. Use control-type IDs, never localised role strings, so programs survive UI language changes.
- A selector must resolve to **exactly one** element. Ambiguity is a failure, never "take the first".
- **Verify before act:** re-check the target is alive and its role and name still match what the planner saw.
- The model may add `"sensitive": true` to **raise** a step's class, never to lower it.
- **Idempotency classes** (executor-owned):

| Class | Verbs | After an ambiguous outcome |
|---|---|---|
| Idempotent | `set_value`, `select`, `ensure_checked`, `ensure_expanded`, `focus` | May retry |
| Non-idempotent | `press`, `key`, `type`, `click` | Re-observe; **never replay blindly** |

- Prefer state-setting verbs over toggles.
- On the first failed expectation the executor stops and sends a compact failure delta to the planner.

## 5. Brain: Router and Planner

| Route | When | Engine | Target |
|---|---|---|---|
| R1 Reflex | Built-in intents (open app, switch window, settings page, volume, media); promoted skills; **exact-match rule**: a "click/press/open X" intent whose target matches exactly one digest element with name score ≥ 0.9 | No model. Deterministic matcher | p50 ≤ 150 ms |
| R3 Planner | Multi-step or ambiguous request | **Text-only model** on the digest. Low effort. Emits JSONL programs | p50 ≤ 1.2 s, p95 ≤ 2.5 s to first action |
| R4 Escalation | Low coverage, target absent from digest, repeated failure | Vision crop, or a frontier model | 2–8 s |

R2 is collapsed into R1. There is no tiny local model on Tier 0, so nothing is designed around one.

**Provider decisions (project owner)**
- **Cloud planner provider: Anthropic.** Default planner model ID: **`claude-haiku-5-5`**. Haiku-class models are used for all testing to control cost.
- **Local planning: Ollama** (opt-in, post-MVP).
- Model choice is settled only by the **M0 bake-off**: TTFT, total time, valid-program rate on hand-captured digests. The research notes hold no TTFT for Haiku-class models. Low effort is not reliably faster (Gemini 3 Flash low effort took 56.0 steps vs 32.5 at medium and finished slower).
- Post-MVP candidates from the notes, all needing the same bake-off: Groq or Cerebras hosted open models (cloud R3); Qwen3.6-35B-A3B at IQ3_XXS (local, 16 GB; 147 tok/s on an RTX 4080 16 GB, text only, so the 4060 Ti will be slower, measure); Claude Opus 5 low or GPT-6 Astra low (R4 cloud; 87.6% in 86 s and 90.8% in 90 s on OSWorld); Holo3.1 4B/9B or UI-TARS-1.5-7B (R4 local grounder).

**Prompt layout (cache-aware, E7)**

1. Static system prompt and schema. Versioned, **no timestamps**. Structured or padded to exceed the provider's minimum cacheable prefix.
2. Per-app profile block (shortcuts, quirks), stable per app.
3. The intent.
4. Full snapshot, then program, then result delta, repeating.

Rules: **no skill summaries in the cached prefix** (skills change, and R1 handles them without a model). Reset history per task; carry at most a one-line summary. Keep the HTTPS connection warm.

**Escalation policy (E8)**
1. One replan on the same model with the failure delta.
2. Escalate to R4 on a second failure at the same step, on coverage below 0.5, or when the target is absent from the digest.
3. After two R4 failures, **stop and ask the user**.
4. Disagreement checks use parallel sampling or token log-probabilities so they do not double latency.

**Budgets:** 6 model calls and 60 s per run without user contact.

**Private mode:** local engines only; if hardware is too low, refuse or send only OCR-masked text.

## 6. Voice front end (post-MVP; Rust-native, no Python)

- Audio via `cpal`.
- **sherpa-onnx for VAD, streaming STT and Kokoro TTS together.** One ONNX runtime, because two runtimes in one process invite DLL conflicts **[verify]**. This replaces the earlier `ort` plus hand-built pipelines.
- **Push-to-talk is the default (E3).** Key release is an unambiguous end of turn; send the STT finalise message on release. This removes the 200 ms VAD wait and the need for Smart Turn in v1. Always-listening with VAD and Smart Turn is a later opt-in.
- The push-to-talk key is a **non-modifier**. The runtime never injects keys while any physical modifier is down (C8).
- Streaming STT: cloud WebSocket (about 250–300 ms final) or local sherpa-onnx with partials.
- Speculation on partials: see §1 item 5 (invisible, budgeted, read-only).
- Barge-in: new speech or real user input cancels the current program.
- Output: earcons plus overlay; Kokoro only for confirmations and questions. **No echo cancellation in v1.**

## 7. Hardware tiers and calibration

**Shipping default:** every tier uses a **cloud planner**. Local models are opt-in, because a cold local model load takes several seconds and would dominate any latency gain.

First-run probe (under 20 s, no downloads): OS and chip, RAM, GPU and **free** VRAM (not total; a 35B-A3B planner at IQ3 uses most of 16 GB and cannot share the card with a grounder or the user's work), NPU, battery and thermal state, Ollama availability. After that, a **running average of real call latencies** replaces one-shot calibration. Thresholds come from measured p50 and p95.

Tiers (six, per review; **provisional**: the research report was not available when v0.2 was written, so rows 1–5 are a best-effort split to be reconciled with the report's table):

| Tier | Hardware | Local | Cloud |
|---|---|---|---|
| 0 | CPU-only, 8 GB | Accessibility and OS OCR only | Planner and vision |
| 1 | CPU-only, 16 GB+ or older iGPU | + small local models, opt-in | Planner |
| 2 | NPU laptops, Apple M1–M2 8–16 GB, NVIDIA 8 GB | + 0.8–4B grounder Q4 for crops | Planner |
| 3 | Apple M3–M5 32 GB+ | + 9B grounder or MoE planner | Hard planning |
| 4 | NVIDIA 16 GB (this dev box: RTX 4060 Ti 16 GB) | + 9B grounder or 35B-A3B MoE planner (uses most of VRAM) | Hard planning |
| 5 | NVIDIA 24 GB+, Apple Max/Ultra 64 GB+ | + 27B VLM planner with vision | Optional |

"M3–M5 32 GB" and "NVIDIA 16 GB" are separate tiers because they behave differently.

- **Quality gate:** a local model is selected only if it passes the eval-suite quality gate as well as a latency threshold.
- Fallback ladder: smaller model, lower resolution, cloud. Re-probe on battery or thermal change.
- **No API key and no local model:** the product offers **R1 only**. Onboarding says so.

## 8. Safety

All mechanisms below are enforced by the runtime, not by the model.

### 8.1 Prompt-injection defences (C2)

"Screen text is data" in the system prompt is kept but is not relied on (measured about 50% residual attack success with defensive prompts alone). Text-first perception adds a surface: accessibility names can hold text the user cannot see.

| # | Mechanism | Detail |
|---|---|---|
| 1 | **Intent scope lock** | Before any screen content is read, derive scope from the user's words alone: allowed apps, highest risk class, whether send/delete/pay is in scope. Rules for built-in intents; otherwise one small model call. Any step outside scope needs confirmation |
| 2 | **Runtime-only risk** | `risk` is not in the planner schema (see 8.2) |
| 3 | **Heuristic taint** | If a `type` or `set_value` argument shares a run of **20+ characters** with recent digest text and the target is a different app, a URL bar or a terminal, confirm |
| 4 | **Digest hygiene** | On-screen, non-zero-size, unclipped nodes only; strip zero-width and control characters; 200-character cap per node |
| 5 | **Label cross-check** | Before a gated press, OCR the target's rectangle and compare with the accessibility name. Mismatch (AX says "Cancel", pixels say "Pay") blocks the step |

### 8.2 Risk classification (C3)

Classes: read, navigate, write, send/submit, delete, pay/purchase, credential, system. **send, delete, pay, credential and system always confirm.**

- The runtime computes risk. The model may add `"sensitive": true` to raise it, never to lower it.
- **Keys are classified by context:** the focused element, the window's default button, and an app-category table (messaging, mail, file manager, terminal, browser). Examples: Enter in a messaging app is send; Delete in a file manager is delete; any key into a terminal is system.
- The planner is told to **prefer pressing a named button** over Enter, so the classifier has text to read.
- An **unnamed button in an app with no profile** is write plus confirm on first use. (Icon-only buttons and non-English UIs defeat an English keyword list.)
- Prefer reversible forms: Recycle Bin, never Shift+Delete.
- Metric: **confirmations per benign task ≤ 0.3**. Above that, users disable the gate.

### 8.3 Self-protection (C4)

- Bungeejump's own process windows are excluded from the tree, selectors and input targets. Any action targeting our PID is refused.
- Confirmation is accepted **only from real input**. Injected events are tagged (§8.4) and rejected by the HUD.
- Own windows excluded from capture (§3.2).
- Command bar and HUD are **non-activating**. The foreground window is recorded before the bar opens, so the "current app" is never bungeejump.
- The confirmation dialog shows the **literal element name and text to be typed**, rendered by the runtime, never a model-written summary.

### 8.4 Kill switch (C8)

| Trigger | Response |
|---|---|
| Esc-Esc, the global hotkey, or a user key press into the target window | **Kill** |
| Mouse movement over 30 px within 150 ms | **Pause** with a resume prompt (trackpad jitter must not kill) |

- Cancellation is **asynchronous** and interrupts typing and waits. On abort, release every held modifier and mouse button.
- Injected input is tagged (`dwExtraInfo` magic value on Windows; event-source user data on macOS) and ignored by the detector. Raw Input may be a lighter detector than a low-level hook, because low-level hooks are silently removed when they exceed the system timeout **[verify both]**.
- Watchdog in the UI process (or the `bj` supervisor) can terminate the core. Run cap: 60 s and 6 model calls.
- No key injection while a physical modifier is down.
- **Target: p99 ≤ 50 ms** from real input to the last injected event.

### 8.5 Per-app policy

Allow, view-only or deny, keyed by executable plus signer (bundle ID on macOS). Defaults:

| Category | Default |
|---|---|
| Password managers, banking, crypto | **deny** |
| Terminals | confirm every command |
| Secure desktop, UAC, elevated windows | **never** |
| Remote desktop and VM windows (input passes to another machine) | deny or confirm |
| Registry and security settings | confirm |
| Other agents' windows | deny or confirm |
| Security software | deny |
| Full-screen games (injected input can trip anti-cheat) | deny |

### 8.6 Audit log
Append-only JSONL with intents, programs, actions, risk decisions and redacted values. No screenshots, audio or video by default. MCP calls are logged the same way.

## 9. Interfaces

- **CLI:** `bj "open notepad and type hello"`, `bj digest`, `bj run program.jsonl`, `bj bench`, `bj doctor`.
- **MCP server (stdio):** `bj mcp` exposes `digest`, `act`, `run_program`, `screenshot_crop`, `ocr`.
  - **MCP calls pass through the Safety Gate** with the same per-app policy and audit log.
  - **Confirmation for a gated step goes to the human** (HUD or terminal), never back to the MCP caller. Otherwise any connected agent is a confused deputy with full desktop control (C11).
- **App (post-MVP):** command bar, HUD, settings (Tauri). On Windows the highlight overlay is a **native layered window** (transparent, non-activating, excluded from capture) owned by the Rust core, avoiding Tauri click-through risk (E11).

## 10. Repository layout

```
bungeejump/
  crates/
    bj-platform/     # neutral trait + windows/ backend + macos/ compile-only stub
    bj-world/        # world model, IDs, digest + deltas, settle detector, coverage
    bj-exec/         # JSONL program schema, executor, expectations, macro-actions
    bj-safety/       # runtime risk, scope lock, taint, app policy, kill switch, audit log
    bj-brain/        # router, Anthropic adapter (+ Ollama later), prompt builder, skills store
    bj-voice/        # post-MVP: cpal, sherpa-onnx, speculation
    bj-probe/        # hardware probe
    bj-cli/          # `bj` binary: CLI + MCP server (no voice or Tauri deps)
  app/               # Tauri 2 app (post-MVP)
  bench/             # spikes, eval harness, results
  docs/
```

## 11. Known risks

| Risk | Mitigation |
|---|---|
| Planner too slow (assumption untested) | M0 spike P gate before any Rust |
| UIA event storms and hung apps | E6: dirty flags, coalescing, 200/s polling fallback, 500 ms timeouts |
| `SetValue` does not fire input events (web, Electron) **[verify]** | Read back; fall back to focus, select-all, paste |
| `Invoke` blocks on modal dialogs **[verify]** | 300 ms worker-thread timeout |
| Chromium/Electron expose about 16 nodes until activated (measured) | E5 activation; OCR and vision fallback |
| Antivirus and SmartScreen flag unsigned builds that hook input and inject keys **[verify]** | Start signing early, before the first public build |
| UI locale changes names and breaks selectors | Prefer `AutomationId`; control-type IDs; skills keyed by locale |
| Chrome restricts remote debugging on the default profile since v136 **[verify]** | Accessibility path now, extension later (§13) |
| Windows UIPI blocks input to elevated windows | Detect, tell the user, never auto-elevate |
| Title-based window matching picks the wrong window (observed) | Match by HWND, process and class |
| macOS overlay click-through, TCC resets, Retina scaling | Deferred; validation path in BUILD_PLAN; physical Mac required before any macOS release |
| Latency numbers are targets | `bench/` turns them into measurements; nothing is claimed until measured |

## 12. Privacy and data handling (E12)

Text-first sends more structured text to the cloud than a screenshot would.

- Scope the digest to the **foreground window**.
- **Never read the value of a password field.**
- **Redact card-number-like patterns** before upload.
- Per-app **"never send to cloud"** list.
- API keys in the **OS credential store**, never in a config file.
- **Telemetry off by default;** traces stay local.
- Cloud planner is Anthropic; the user supplies their own key. Private mode keeps everything local.

## 13. Browser path

- **MVP: accessibility.** Read the URL from the address bar so policy can be keyed by domain (banking, payment pages).
- **CDP against the user's real profile is not viable:** Chrome has restricted remote debugging on the default profile since v136 **[verify]**.
- **Long term:** a browser extension with native messaging, giving a DOM-level digest and per-domain policy.
- **Reuse:** run agent-desktop snapshots on the same six apps as a **test oracle** (Spike D, two hours) and read its source for patterns (Apache-2.0); consider its macOS backend as the starting point for ours. It is **not on the hot path**: a CLI spawn per call has no live event cache. Avoid Cua Driver's private-API background input.

## 14. Licensing

- **Apache-2.0** (or dual MIT/Apache-2.0) for the patent grant.
- Keep a **third-party notices** file from the start.
- Exclude **Holo4-27B** and **AGPL OmniParser** artifacts.
- Check each Holo3.1 licence before bundling or recommending it.
- Begin **code signing** early (Windows first), before the first public build.
