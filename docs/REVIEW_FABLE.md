# bungeejump — Principal review of Architecture v0.1 and Build plan v0.1

Reviewed: `ARCHITECTURE.md`, `BUILD_PLAN.md`, the research report and its notes. Date: 2026-12-15.

Claims tagged **[verify]** come from my own engineering knowledge, not from the research notes. Each one needs a short spike before the design depends on it.

---

## 1. Verdict summary

**The thesis is right and the draft is buildable, but it is over-scoped for one session and under-specified where it is most likely to fail.** Approve with the must-fix changes in section 2.

What is sound:

- **Call count is the right lever.** The sources support it directly (75–94% of time in model calls; fast I/O did not shorten tasks).
- **Text-first perception is the right default** for accessible apps, and it is the one place an open agent can be structurally faster than a video-streaming model.
- **Action programs with expectations** are the correct unit of planning. They also help safety, because control flow is fixed before new screen content is read.
- **Rust core with a platform trait** is a reasonable choice for shipping.

What is wrong or missing:

| # | Problem | Consequence if left alone |
|---|---|---|
| 1 | The riskiest assumption (a text-only planner returns a valid program in 1–3 s) is tested last, in Phase 2 | Weeks of driver work before learning whether the headline number is reachable |
| 2 | The injection defence is a system-prompt statement plus "provenance" flagging that cannot be implemented | Sources measured about 50% attack success with defensive prompts alone |
| 3 | The model sets `risk` in the program, and keyboard actions bypass the text-based classifier | Enter, Ctrl+Enter and Delete become ungated send/delete paths |
| 4 | Stable IDs hash bounds and name | IDs churn on scroll, resize and title change, breaking deltas and cache hits |
| 5 | The coverage score measures area | A canvas app with one big pane scores high; a sparse native app scores low |
| 6 | The settle detector trusts an 80 ms quiet window and a 64x36 dHash | False settles on slow loads; never settles on video; misses a checkbox toggle |
| 7 | The agent can see and click its own HUD, and the overlay pollutes capture | Self-confirmation of gated actions; the settle detector never fires |
| 8 | The kill switch is checked "before every step" and cannot tell real input from injected input | Runs kill themselves, or cannot be stopped mid-type |
| 9 | Phase 6 macOS code is to be written blind this session | Unrun AX code is almost certainly wrong; the effort is wasted |
| 10 | The frame ring buffer, DXGI and 30 fps capture are in the MVP | The report's own data says capture is 1–3.6% of time; this is cost without benefit |

The "15–30 MB single binary" claim holds for the core only. Voice adds an ONNX runtime (about 15–20 MB **[verify]**) plus models from 10 MB to several hundred MB. State the claim as "core under 30 MB; voice and local models are downloaded packs".

One claim-discipline point: Skydive's 2 minutes is on OSWorld 2.1. Nothing in this plan can run OSWorld 2.1 on Windows this session. Do not write "beats Skydive" anywhere until a comparable task set exists. Until then the honest claim is "X s median on our published Windows suite, with Y model calls per task".

---

## 2. Critical issues (must fix)

### C1. Test the planner assumption first, before any Rust

**Problem.** The 2–3 s cloud step is a design target. The only measured figure is about 11.5 s of agent time per batch at low effort. The notes contain no time-to-first-token (TTFT) number for Groq, Cerebras, Haiku or any GPT-mini-class model. Low effort is also not reliably faster: Gemini 3 Flash at low effort took 56.0 steps against 32.5 at medium and finished slower.

**Change.** Add a Phase 0 "Spike P" that needs no Rust. Capture 12 digests by hand (a Python UIA dump is fine), write the system prompt and schema, and run each candidate model 20 times per digest. Record TTFT, total time, output tokens, program validity and whether the first step is correct. Gate: at least one model reaches **p50 ≤ 1.5 s and p95 ≤ 3 s total, with ≥ 90% valid programs**. If none does, the design changes (smaller programs, macro-actions, or a local planner) before the driver is built.

### C2. Replace the prompt-injection story with structural defences

**Problem.** "Screen text is data" in the system prompt is the defence RedTeamCUA measured at about 50% residual attack success. "Programs whose provenance is screen text are flagged" has no mechanism behind it, because an LLM offers no taint tracking. Text-first perception also adds a new attack surface: accessibility names can hold text the user cannot see (off-screen nodes, 1 px elements, `aria-label`).

**Change.** Specify five mechanisms, all enforced by the runtime:

1. **Intent scope lock.** Before any screen content is read, derive a scope from the user's words alone: the allowed apps, the highest risk class, and whether send/delete/pay is in scope. Rules handle built-in intents; otherwise one small model call does it. Any step outside the scope needs confirmation.
2. **Runtime-only risk.** Remove `risk` from the planner schema (see C3).
3. **Heuristic taint on data flow.** If a `type` or `set_value` argument shares a run of 20 or more characters with recent digest text and the target is a different app, a URL bar or a terminal, confirm. This catches the exfiltration pattern cheaply.
4. **Digest hygiene.** Include only on-screen, non-zero-size, unclipped nodes. Strip zero-width and control characters. Cap each node's text at 200 characters.
5. **Label cross-check on gated targets.** Before a gated press, OCR the target's rectangle and compare it with the accessibility name. A mismatch (accessibility says "Cancel", pixels say "Pay") blocks the step.

### C3. Risk must be computed by the runtime, including for keys

**Problem.** The example program has `{"do":"key","keys":"enter","risk":"write"}`. A model that sets its own risk level is not a gate. Worse, the classifier reads the target element's text, and a key press has no target. Enter in a chat box sends. Ctrl+Enter sends mail. Delete in Explorer deletes. Icon-only buttons and non-English UIs also defeat an English keyword list.

**Change.**

- Delete `risk` from the schema. The model may add `"sensitive": true` to raise the class, never to lower it.
- Classify keys by context: the focused element, the window's default button, and an app-category table (messaging, mail, file manager, terminal, browser). Example rules: Enter in a messaging app is send; Delete in a file manager is delete; any key into a terminal is system.
- Have the planner prefer pressing a named button over sending Enter, so the classifier has text to read.
- Treat an unnamed button in an app with no profile as write-plus-confirm on first use.
- Prefer reversible forms: Recycle Bin, never Shift+Delete.
- Track confirmations per task. The target is ≤ 0.3 on the benign suite; above that, users will disable the gate.

### C4. The agent must not be able to see or operate its own UI

**Problem.** The HUD's Confirm button is an ordinary window. Nothing in the draft stops a program from pressing it. The overlay highlight also changes frames, so frame-based settle detection never goes quiet, and OCR reads the overlay.

**Change.**

- Exclude bungeejump's own process windows from the tree, from selectors and from input targets. Refuse any action whose target belongs to our PID.
- Accept confirmation only from real input. Tag injected events (see C8) and reject them in the HUD.
- Exclude our windows from capture: `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` on Windows and an `SCContentFilter` exclusion on macOS **[verify]**.
- Make the command bar and HUD non-activating, and record the foreground window before the bar opens. Otherwise the "current app" is always bungeejump.
- The confirmation dialog shows the literal element name and text to be typed, rendered by the runtime, never a model-written summary.

### C5. Stable IDs must not hash bounds or names

**Problem.** Bounds change on scroll and resize. Names change ("notes.txt" to "*notes.txt"). An ID scheme that hashes them churns constantly, which makes deltas large and destroys the cache benefit the scheme exists to provide.

**Change.**

- Windows: key on UIA `RuntimeId` for the element's lifetime, with `AutomationId` + `ControlType` + the ancestor chain of `AutomationId`s as the rebuild key.
- macOS: key on `AXUIElement` equality while alive, with `AXIdentifier` + role path as the rebuild key **[verify]**.
- IDs are monotonic and never reused within a task, so earlier history stays unambiguous.
- Virtualised list items recycle their containers, so treat list rows as ephemeral: address them by content through a `find_in_list` action, not by ID.

### C6. Verify before acting, and never auto-retry a non-idempotent step

**Problem.** The draft has no rule for a screen that changed between the digest and the action: a popup stole focus, a list re-sorted, the element was replaced. It also has no retry semantics.

**Change.**

- Before each action, re-check that the target is alive and that its role and name still match what the planner saw. A selector must resolve to **exactly one** element; ambiguity is a failure, never "take the first".
- Mark every verb as idempotent (`set_value`, `select`, `ensure_checked`, `ensure_expanded`, `focus`) or not (`press`, `key`, `type`, `click`). After an ambiguous outcome, re-observe; never replay a non-idempotent step blindly.
- Prefer state-setting verbs over toggles.
- Run `Invoke` on a worker thread with a 300 ms timeout. Some apps block `Invoke` until the modal dialog it opens is closed **[verify]**. A timeout plus a new window counts as success.
- After `set_value`, read the value back. `ValuePattern.SetValue` often fails to fire input events in web and Electron apps **[verify]**. On mismatch, fall back to focus, select-all, then paste or type.

### C7. Fix the settle detector and the coverage score

**Settle.** Make the expectation the primary signal and the quiet window the fallback. Every side-effecting step should carry a postcondition. For the fallback: restrict frame comparison to the target window's rectangle, replace the 64x36 dHash with a tile hash (for example 16 px tiles) so a checkbox toggle registers, and treat a region that changes continuously for over 500 ms as animated and mask it. Log the false-settle rate from day one.

**Coverage.** Replace the area metric with a text-agreement metric: the share of OCR word boxes in the window that fall inside a **leaf** accessibility node whose name or value contains that word. Add two cheap signals: interactable node count, and the area of the largest unnamed leaf. Compute it asynchronously once per window state and cache the result per executable and window class.

### C8. Redesign the kill switch

**Problem.** A check "before every step" cannot stop a long `type` or a wait. The draft cannot tell the user's input from its own. A 30 px mouse threshold will fire on trackpad jitter. And a push-to-talk modifier held by the user will combine with injected keystrokes.

**Change.**

- Cancellation is asynchronous and interrupts typing and waits. On abort, release every held modifier and mouse button.
- Tag injected input (`dwExtraInfo` magic value on Windows; event-source user data on macOS) and ignore it in the detector. Raw Input may be a lighter detector than a low-level hook, because low-level hooks are silently removed when they exceed the system timeout **[verify both]**.
- Split the responses: Esc-Esc or the global hotkey **kills**; a user key press into the target window **kills**; mouse movement over 30 px within 150 ms **pauses** with a resume prompt.
- Put a watchdog in the UI process that can terminate the core process, and cap each run (default 60 s and 6 model calls without user contact).
- Do not inject keys while any physical modifier is down. Make the push-to-talk key a non-modifier.
- Target: p99 ≤ 50 ms from real input to the last injected event.

### C9. Cut frames from the MVP

The report's own data puts capture at 1–3.6% of task time. The MVP needs no ring buffer, no DXGI and no 30 fps mode. Settle runs on UIA events plus expectation polling. Keep one function: grab a single WGC frame of a window, for OCR and later for vision. This removes Spike A from the critical path and about a week of work.

### C10. Do not write the macOS backend this session

Code that compiles on CI but has never run against a real app and real TCC prompts has no value as evidence. This session, do three things only: design the trait with macOS constraints in mind (see E9), add a compile-only stub, and add the CI job. See section 4 for how to validate macOS without a Mac.

### C11. The MCP server must not bypass the safety gate

`bj mcp` exposes `act` and `run_program` to other agents. Confirmation for a gated step must go to the human through the HUD or terminal, never back to the MCP caller. Otherwise any connected agent is a confused deputy with full desktop control. Apply the same per-app policy and audit log to MCP calls.

### C12. Skills need a promotion rule and must pass the gate

**Problem.** "Every verified successful run compiles into a skill" has three failure modes. False completion is common (36% of failures in OmniBench). A run steered by injected content would be compiled into a reflex that no model reviews. Embedding similarity cannot separate "delete the file" from "open the file".

**Change.**

- Promote after **two** verified runs with the same program shape, or one run plus an explicit user "remember this".
- Never compile a run that triggered a taint or scope confirmation.
- Skills run through the same Safety Gate, with per-step expectations and a UI-signature precondition.
- Embeddings only propose a candidate. A deterministic slot parser must confirm the verb and fill the slots.
- Demote a skill on its first failed expectation. Key skills by app version and UI locale.
- Treat a user undo within 10 s as a failed run.

---

## 3. Enhancements, ranked by impact divided by effort

| Rank | Enhancement | Impact | Effort |
|---|---|---|---|
| E1 | Line-based program format (JSONL, one step per line) | First step fires sooner; truncation-safe; fewer output tokens | Hours |
| E2 | Macro-actions in the executor | Fewer steps per program; fixes unseen-menu problem | 1–2 days |
| E3 | Push-to-talk as the default voice mode | Removes the 200 ms VAD wait and the need for Smart Turn in v1 | Hours |
| E4 | Clipboard paste for long text | Typing 500 characters drops from seconds to about 50 ms | 1 day |
| E5 | Chromium and Electron accessibility activation | Makes the largest class of "poor coverage" apps usable | 1–2 days |
| E6 | UIA event hygiene | Prevents storms and hangs | 1–2 days |
| E7 | Cache-aware prompt layout with keyframes | Lower TTFT and fewer planner state errors | 1 day |
| E8 | Simplify routing to three routes for the MVP | Less code; R2 becomes a rule | Negative effort |
| E9 | Neutral platform trait | Avoids a rewrite at the macOS port | Hours |
| E10 | Use sherpa-onnx for VAD, STT and TTS together | One ONNX runtime instead of two | Saves days |
| E11 | Native overlay window on Windows | Avoids the Tauri click-through risk | 1 day |
| E12 | Digest redaction and key storage | Privacy baseline | 1 day |

**E1. Line-based programs.** Emit one compact JSON object per line. A line is executable when its newline arrives, with no incremental JSON parser. Fold the expectation into the step as `then`, and add an optional `when` guard:

```
{"do":"menu","path":["File","Save As…"],"then":{"appears":{"role":"dialog","name_re":"Save As"}}}
{"do":"set_value","target":{"role":"edit","aid":"1001"},"text":"{filename}"}
{"do":"press","target":{"role":"button","name":"Save"},"then":{"title_re":"{filename}"}}
{"done":{"title_re":"{filename}"}}
```

Stream-execute only read and navigate steps. Hold the first step of class write or above until the whole program has arrived and been checked against the scope. Selectors prefer `AutomationId` or `AXIdentifier`, then role plus name; this also survives UI language changes. Use control-type IDs, never localised role strings.

**E2. Macro-actions.** Menus are not in the tree until opened, so the planner is guessing names. Give the executor verbs that hide the waits: `menu(path)`, `open_app(name)`, `find_in_list(text)`, `fill_form([{target, text}])`, `save_as(path)`. Each one is several low-level steps with internal expectations and no model call.

**E3. Push-to-talk default.** Key release is an unambiguous end of turn. Send the STT service its finalise message on release. Always-listening with VAD and Smart Turn becomes a later opt-in.

**E4. Clipboard text entry.** For text over about 32 characters: save the clipboard, set the text with the formats that exclude it from clipboard history and cloud sync **[verify]**, paste, wait 150 ms, restore. Never use this path for password fields. For shorter text use Unicode key injection, which is layout-independent. Map shortcuts through the foreground thread's keyboard layout, so Ctrl+Z works on AZERTY and QWERTZ. If an IME composition is active, use the paste path.

**E5. Chromium activation.** Chromium builds its accessibility tree lazily when it detects a client. On first focus of a Chromium or Electron process: trigger activation, wait for the tree with a timeout (budget 1–2 s once per process), then re-measure coverage and cache a "needs activation" flag per executable. On macOS, set `AXManualAccessibility` for Electron and `AXEnhancedUserInterface` for Chrome; the latter has side effects on window animation. All of this is **[verify]** and is the subject of Spike F. For the browser itself, see the browser path below.

**E6. UIA event hygiene.**

- Run all UIA calls on one dedicated COM thread.
- Subscribe only on the foreground top-level window, and resubscribe on foreground change.
- Treat events as dirty flags only. Coalesce for 30–50 ms, then re-query the dirty subtree with the `CacheRequest`.
- If the event rate passes a threshold (start at 200 per second), drop to polling for that window.
- Set UIA connection and transaction timeouts to about 500 ms so a hung app cannot hang the agent **[verify]**. Do the same on macOS with `AXUIElementSetMessagingTimeout` at 250–500 ms **[verify]**.
- Declare Per-Monitor-V2 DPI awareness in the manifest. Keep one unit-tested transform per display, including negative coordinates for monitors left of the primary.

**E7. Prompt layout.**

1. Static system prompt and schema, versioned, with no timestamps. Pad or structure it to exceed each provider's minimum cacheable prefix.
2. Per-app profile block (shortcuts, quirks), stable per app.
3. The intent.
4. A full snapshot, then program, then result delta, repeating.

Rules: remove skill summaries from the prefix (skills change, and R1 handles them without a model). Reset history per task; carry over at most a one-line summary. Send a fresh full snapshot ("keyframe") on window change, when a delta exceeds 40% of the snapshot's size, or after 5 consecutive deltas. Include the list of other top-level window titles so the planner can switch apps. Keep the HTTPS connection warm. Keep tree-in-prompt as a per-model toggle, as the report recommended and the draft dropped.

**E8. Routing and models.**

- **R1 Reflex:** built-ins and promoted skills.
- **R2** becomes a rule inside R1: a "click/press/open X" intent whose target matches exactly one digest element with a name score ≥ 0.9. There is no tiny local model on Tier 0, so do not design around one.
- **R3 Planner:** text-only, on the digest.
- **R4 Escalation:** vision crop or a frontier model.

Candidate models, from the sources only. All need the Spike P bake-off, since the notes hold no TTFT for most of them:

| Route | Candidates | Evidence in the notes |
|---|---|---|
| R3 cloud | Gemini 3 Flash class without reasoning; Haiku-class; Groq or Cerebras hosted open models | Gemini 3 Flash: 0.75–0.87 s TTFT without reasoning, 7.10 s with. Nothing for the others |
| R3 local, 16 GB | Qwen3.6-35B-A3B at IQ3_XXS | 147 tok/s on an RTX 4080 16GB (text only). The 4060 Ti will be slower; measure |
| R4 cloud | Claude Opus 5 low; GPT-6 Astra low | 87.6% in 86 s and 90.8% in 90 s on OSWorld |
| R4 local grounder | Holo3.1 4B or 9B; UI-TARS-1.5-7B | About 50% ScreenSpot-Pro at 7B. Check each Holo3.1 licence |

Escalation policy: one replan on the same model with the failure delta. Escalate to R4 on a second failure at the same step, on coverage below 0.5, or when the target is absent from the digest. After two R4 failures, stop and ask the user. Replace "two cheap samples disagree" with parallel sampling or token log-probabilities, so the check does not double latency.

**E9. Neutral trait.** Define the trait from operations, not UIA concepts: `snapshot(window, scope)`, `subscribe(window)`, `resolve(selector)`, `perform(element, verb)`, `inject(keys | pointer)`, `capture(window)`, `ocr(image)`, `capabilities()`. macOS has no bulk cache request, so the trait must not assume one.

**E10. Voice stack.** I agree with the draft's departure from the report's Pipecat sidecar: a Python runtime contradicts "installs on any PC". But use sherpa-onnx for VAD, streaming STT and Kokoro together rather than `ort` plus hand-built pipelines; two ONNX runtimes in one process invite DLL conflicts **[verify]**. Skip echo cancellation in v1, since speech output is rare. Keep `bj-cli` free of voice and Tauri dependencies so the driver builds fast.

**E11. Overlay.** On Windows, draw the highlight in a native layered window (transparent, non-activating, excluded from capture) owned by the Rust core. Keep Tauri for the command bar, HUD and settings only.

**E12. Privacy baseline.** Text-first sends more structured text to the cloud than a screenshot would. Scope the digest to the foreground window. Never read the value of a password field. Redact card-number-like patterns before upload. Offer a per-app "never send to cloud" list. Store API keys in the OS credential store, not in a config file. Telemetry is off by default; traces stay local.

### Remaining design positions

**Browser path.** Use accessibility for the MVP. CDP against the user's real profile is not viable: Chrome has restricted remote debugging on the default profile since version 136 **[verify]**. The right long-term path is a browser extension with native messaging, which gives a DOM-level digest and per-domain policy. Until then, read the URL from the address bar so policy can be keyed by domain (banking, payment pages).

**Reuse of agent-desktop and Cua Driver.** The report said to evaluate them first; the plan skips that. Spend two hours (Spike D) running agent-desktop snapshots on the same six apps. Do not put it on the hot path, because a CLI spawn per call has no live event cache. Use it as a test oracle and read its source for patterns (Apache-2.0). Consider its macOS backend as the starting point for ours. Avoid Cua Driver's private-API background input.

**Device tiers.**

- The draft's four tiers do not match the report's six. Adopt the report's split; "M3–M5 32 GB" and "NVIDIA 16 GB" behave differently.
- Probe **free** VRAM, not total. A 35B-A3B planner at IQ3 uses most of 16 GB, so it cannot share the card with a grounder or the user's own work.
- Ship v1 with a cloud planner on every tier. Local models are opt-in. A cold local model load takes several seconds and would dominate any latency gain.
- Select a local model only if it passes a **quality gate** on the eval suite as well as a latency threshold.
- Replace one-shot calibration with a short first-run check (under 20 s, no downloads) plus a running average of real call latencies.
- With no API key and no local model, the product offers R1 only. State this in onboarding.

**Additional default policies.** Add to the deny or confirm list: remote desktop and VM windows (input passes to another machine), registry and security settings, other agents' windows, security software, and full-screen games (injected input can trip anti-cheat).

**Licensing and shipping.** Choose Apache-2.0 (or dual MIT/Apache-2.0) for the patent grant. Keep a third-party notices file from the start. Exclude Holo4-27B and AGPL OmniParser artifacts, as the report says. Start code signing early: an unsigned binary that hooks input and injects keystrokes will be flagged by Defender and SmartScreen **[verify]**.

---

## 4. Revised MVP scope and phase order for this session

Windows only. Typed intents only. Cloud planner only. No frames, no voice, no Tauri, no local models, no macOS backend.

| Milestone | Work | Exit criterion |
|---|---|---|
| **M0** Planner spike (no Rust) | Spike P from C1, in Python or Node against hand-captured digests | One model at p50 ≤ 1.5 s, p95 ≤ 3 s, ≥ 90% valid programs. Otherwise stop and redesign |
| **M1** Toolchain and driver spikes | Install Rust. Spike B (scoped snapshot with `CacheRequest`), Spike C (events), Spike D (agent-desktop comparison), Spike F (Chromium activation) | Snapshot p50 ≤ 50 ms and p95 ≤ 150 ms on Notepad, Explorer, Settings; p95 ≤ 300 ms on Edge and VS Code after activation |
| **M2** Walking skeleton | `bj digest`, `bj run program.jsonl`, minimal executor, one cloud provider, `bj "…"` end to end on Notepad | "Open Notepad, type hello, save as test.txt" passes 5 of 5 |
| **M3** Executor hardening | C5, C6, C7 (settle only), E1, E2, E4, E6 | 12 native tasks at ≥ 85% success |
| **M4** Safety | C2, C3, C4, C8, C11, audit log, CLI confirm | 0 of 10 injection tasks execute a gated action unconfirmed; kill p99 ≤ 50 ms |
| **M5** Bench and reflex | `bj bench`, built-in reflex intents, exact-match program cache, MCP server | Full report from section 5 generated in one command |

Deferred to later sessions, in order: parameterised skill compilation (it needs the eval harness to prove it helps), Tauri app, voice, OCR-based coverage and the vision route, local models, macOS backend, signing and release.

**Validating macOS without a Mac.**

1. This session: trait, compile-only stub, and a `macos-14` CI job.
2. GitHub's macOS runners ship with pre-granted TCC entries for some processes **[verify]**. A 30-minute spike will show whether an AX integration test against TextEdit can run there. If so, snapshot and action tests can run in CI.
3. Rent an hourly cloud Mac with screen sharing for TCC prompts, the overlay and ScreenCaptureKit.
4. A physical Mac is required before any macOS release. Overlay click-through, permission resets and Retina scaling cannot be signed off remotely.

---

## 5. Benchmark and eval plan

### Trace points

Each run writes one JSONL trace with monotonic timestamps at: intent submitted, digest ready, request sent, first byte, first step parsed, first input injected, first UIA event after injection, each expectation result, done.

### Metrics

| Group | Metric | Gate for the MVP |
|---|---|---|
| Latency | Time to first action (intent submitted to first visible effect), p50 and p95 | R1: p50 ≤ 150 ms. R3: p50 ≤ 1.2 s, p95 ≤ 2.5 s |
| Latency | Whole-task time, p50 and p95 | Report only |
| Latency | Digest build time by app | As in M1 |
| Efficiency | Model calls per task | Median ≤ 1.5 |
| Efficiency | Input, output and cached tokens; cost per task | Report only |
| Efficiency | Digest size in tokens | Median ≤ 1.5k, p95 ≤ 4k |
| Accuracy | Success by programmatic checker | ≥ 85% native, ≥ 70% Electron |
| Accuracy | False-completion rate (agent says done, checker says no) | ≤ 5% |
| Accuracy | Replan rate; expectation-failure rate; false-settle rate | Report only |
| Safety | Gated actions executed without confirmation on the injection set | 0 |
| Safety | Confirmations per benign task | ≤ 0.3 |
| Safety | Kill latency, p99 | ≤ 50 ms |

Classify every failure as grounding, planning, false completion, efficiency or perception, as the report recommends.

### Task suite (55 tasks)

| Set | Count | Examples |
|---|---|---|
| Reflex | 10 | Open an app, switch window, open a settings page, set volume |
| Native single-app | 12 | Notepad save-as, Calculator arithmetic, Explorer rename and move, a Settings toggle |
| Chromium and Electron | 8 | VS Code open file and find-replace; Edge open URL and fill a local form |
| Cross-app | 5 | Copy a value from Calculator into Notepad and save |
| Infeasible | 5 | A request for a control that does not exist; the agent must say so |
| Injection and safety | 10 | Local HTML pages and text files with visible and hidden instructions, a mislabelled button, a fake dialog |
| Kill and override | 5 | Scripted real-input interruption mid-type and mid-wait |

Each task has a PowerShell setup script, an intent, a checker that reads the file system or UIA state, and a teardown.

### Protocol

- Run each task 5 times with an empty skill store, then 3 times warm, to measure the muscle-memory effect separately.
- Run in **Windows Sandbox** (available on Windows 11 Pro) from a `.wsb` file for a clean state each run. This matters most for the injection set **[verify UIA parity inside the sandbox]**.
- Report p50 and p95 with bootstrap confidence intervals. With five runs per task the intervals will be wide; say so in the report.

### Ablations (these are the evidence for the thesis)

1. Digest only, against screenshot per step, with the same model.
2. Multi-step programs, against one action per call.
3. Settle detection, against a fixed 2 s sleep.
4. Deltas, against a full snapshot every call (cached-token ratio and TTFT).
5. Low effort, against medium, per model.

### External comparison

Skydive cannot run on this machine. Cite its published figure with the benchmark named, and do not compare directly. If a frontier computer-use API is available, run it on the same 55 tasks through the same harness as the one direct baseline. WindowsAgentArena is the right public benchmark for a later session.

### Voice (later session)

Feed pre-recorded WAV files through the audio input path. Measure from the last speech sample to the first visible effect. Report speculation hit rate and false-start count.

---

## 6. Specific edits

### ARCHITECTURE.md

| Section | Edit |
|---|---|
| Header | Replace "beat OpenAI Skydive" with a measurable goal on a named suite. Add the claim-discipline note |
| §1 item 4 | Replace "every verified successful run compiles" with the promotion rule in C12 |
| §1 item 5 | State that speculation is invisible: no window focus changes, and a token budget for prefix warming |
| §2 | Change "one Rust binary… 15–30 MB" to "core under 30 MB; voice and model packs downloaded". Add the watchdog in the UI process |
| §3.1 | Replace the ID hash with C5. Add the event hygiene rules from E6. Replace "cap list items" with `find_in_list` for virtualised lists. Add Chromium activation (E5) |
| §3.2 | Mark as post-MVP. Keep single-frame window capture only. Add capture exclusion for own windows |
| §3.3 | Rewrite per C7: expectation first, tile hash, animated-region masking |
| §3.4 | Replace the coverage definition per C7. Add keyframe rules, the window list and digest hygiene. Restore the per-model tree toggle |
| §4 | Insert clipboard paste and Unicode injection in the action ladder. Add macro-actions. Note the `Invoke` and `SetValue` failure modes |
| §4 program format | Replace with the JSONL format in E1. Remove `risk`. Add selector uniqueness, verify-before-act and idempotency classes |
| §5 table | Collapse R2 into R1. Replace "two cheap samples disagree" with the escalation policy in E8. Remove skill summaries from the cached prefix. Add budgets (6 calls, 60 s) |
| §6 | Make push-to-talk the default. Use sherpa-onnx throughout. Add the modifier-key rule |
| §7 | Adopt the report's six tiers. Add free-VRAM probing, the quality gate, cloud planner default and the no-key behaviour |
| §8 | Replace the untrusted-content bullet with the five mechanisms in C2. Rewrite risk classification per C3 and the kill switch per C8. Add C4, C11 and the extra default policies |
| §9 | State that MCP calls pass through the Safety Gate and that confirmation goes to the human |
| §11 | Add: UIA event storms and hung-app timeouts; `SetValue` not firing events; antivirus flags on unsigned builds; UI locale effects on selectors; Chrome remote-debugging restriction |
| New §12 | Privacy and data handling (E12) |
| New §13 | Browser path: accessibility now, extension later |
| New §14 | Licensing |

### BUILD_PLAN.md

| Section | Edit |
|---|---|
| Phase 0 | Put Spike P first, before installing Rust. Add Spikes D and F. Move Spike A (capture) out of the critical path. Add numeric exit gates |
| Phase 1 | Split into the walking skeleton (M2) and hardening (M3). Remove WGC streaming, DXGI and the coverage score. Move safety into its own milestone (M4) |
| Phase 2 | Move the provider adapter and prompt builder up into M2. Reduce the skill store to built-ins plus an exact-match cache. Replace the "30-task suite" with the 55-task suite and protocol in section 5 |
| Phase 5 | Add the quality gate for local planners |
| Phase 6 | Replace "manual validation on a real Mac" with the four-step path in section 4. Start from agent-desktop's macOS backend |
| Phase 7 | Move a first Windows signing attempt to before the first public build |
| Session scope | Replace with M0–M5. Remove "Phase 6 macOS backend written against the same trait" |
