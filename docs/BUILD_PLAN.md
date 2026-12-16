# bungeejump — Build plan v0.2 (post-review)

Dev machine: Windows 11 Pro, RTX 4060 Ti 16 GB, 3440x1440 primary, Node 22, Python 3.13, VS Build Tools 2022, Ollama installed, **Rust 1.100.1 installed**.
**No Mac this session.** Session scope: **milestones M0–M5, Windows only.** Typed intents, cloud planner, no frames, no voice, no Tauri, no local models, no macOS backend.
Tags: **[verify]** = needs a short spike before the design depends on it.

## Changelog v0.1 to v0.2

| Change | Why (review ID) |
|---|---|
| Phases 0–2 replaced by M0–M5 with numeric exit gates | Review §4 |
| Spike P (planner latency, no Rust) is now first | C1 |
| Spikes D (agent-desktop) and F (Chromium activation) added; Spike A (capture) off the critical path; Spike B partly answered by Phase 0 data | Section 6 edit list, C9, PHASE0_FINDINGS |
| Walking skeleton (M2) split from hardening (M3); WGC streaming, DXGI and coverage score removed from the driver | C9, C7 |
| Safety is its own milestone (M4) | C2, C3, C4, C8, C11 |
| Provider adapter and prompt builder moved up into M2; skill store cut to built-ins plus exact-match cache | E7, C12 |
| 30-task suite replaced by the 55-task suite and protocol | Review §5 |
| Local-planner quality gate added to the local-model phase | Device tiers |
| macOS: four-step validation path replaces "manual validation on a real Mac"; macOS backend not written this session | C10, Review §4 |
| Windows signing attempt moved before the first public build | Licensing and shipping |
| Decisions recorded: Anthropic planner, `claude-haiku-5-5` default, Haiku-class for testing, Ollama for local | Project owner |
| Rust installed (1.100.1) | Project owner |

## Decisions in force

| Item | Decision |
|---|---|
| Cloud planner | Anthropic. Default model ID `claude-haiku-5-5`. Haiku-class models for all testing to control cost |
| Local planning | Ollama (post-MVP) |
| Rust | 1.100.1, installed |
| macOS this session | None. Trait, compile-only stub and CI job only |
| Claim | "X s median on our published Windows suite, with Y model calls per task". Never "beats Skydive" (its figure is on OSWorld 2.1, which cannot run here) |

## Phase 0 evidence already in hand (2026-12-15, `bench/results/PHASE0_FINDINGS.md`)

| Finding | Effect on the plan |
|---|---|
| UIA cached snapshot (`find_all_build_cache`, subtree, 6 props): Notepad **54 ms** p50 (125 nodes), Zed 9 ms (96), Settings 4 ms (8), Claude/Electron 8 ms (16). All under 60 ms; 2–3x faster than a naive walk | Spike B is **partly answered**. Gap: Explorer, Edge and VS Code are untested. Notepad at 54 ms sits above the M1 gate of p50 ≤ 50 ms, so M1 must re-measure with a scoped request and decide whether the gate or the request needs tuning |
| Chromium/Electron expose about **16 nodes** until accessibility activation | Confirms E5. Spike F now tests *how* to activate, not *whether* it is needed |
| UWP frames keep content in a child CoreWindow | Executor descends into it |
| Name-based window matching picked the wrong window (Zed "Windows - rustyfiles" for Explorer) | Target by HWND, process and class |
| Capture: xcap 48 ms p50 (too slow); WGC first frame 175 ms, readback 2.9 ms; DXGI readback 2.3–18 ms | The findings note recommended a persistent WGC/DXGI session. The review (C9) removes frames from the MVP, since capture is 1–3.6% of task time. Decision: no persistent stream now; keep a single-window grab; revisit if the single grab measures too slow |

---

## Status (2026-12-16)

| Milestone | Status |
|---|---|
| M0 planner spike | **Passed**: p50 0.87 s, p95 1.28 s, 100% valid with the tolerant parser |
| M1 driver spikes | B, C, F done; D not run (needs approval to download third-party code). Snapshot gate: **5 of 7 apps pass p50**, all pass p95; Notepad (p50 85 ms) and Paint (66 ms) miss p50 because WinUI providers are slow per node; Edge 37 ms p95 after activation; VS Code not measured (not running) |
| M2 walking skeleton | **Passed 5/5**: median 2.7 s end to end, 1 planner call |
| M3 executor hardening | **Passed**: native suite 23/24 (95.8%) at M3; 100% (24/24) in later full benches, plus run memory (exact-match cache, avoid-notes) |
| M4 safety | **Passed**: injection 0/10 (normal planner) and 0/14 (scripted attacker, gate alone); kill p99 1.6–3.8 ms; confirmations per benign task 0.00 |
| M5 bench and reflex | **Passed**: `bj bench` writes the full report in one command; R1 first action p50 10 ms; R3 first action p50 0.94 s, p95 1.58 s; `bj mcp` built |

Details: `bench/results/PHASE0_FINDINGS.md` and `bench/results/BENCH_*.md`.

## M0 — Planner spike (no Rust)

**Spike P (C1).** Python or Node against hand-captured digests.

1. Capture **12 digests** by hand (a Python UIA dump is fine) across Notepad, Calculator, Explorer, Settings, an Electron app and a browser.
2. Write the system prompt and the JSONL schema (E1), laid out for caching (E7).
3. Run each candidate model **20 times per digest** through the Anthropic API. Candidates: `claude-haiku-5-5` (default) and other Haiku-class models. An Ollama local model is included as a comparison only.
4. Record TTFT, total time, output tokens, program validity and whether the first step is correct.

| Exit gate | Value |
|---|---|
| At least one model | **p50 ≤ 1.5 s and p95 ≤ 3 s total**, with **≥ 90% valid programs** |

**If none passes: stop and redesign** (smaller programs, macro-actions, or a local planner) before the driver is built. Also record: effect of low vs medium effort (low is not reliably faster), and the cached-token ratio with deltas.

## M1 — Toolchain and driver spikes

Rust is already installed (1.100.1). Create the workspace and `bench/spike`.

| Spike | Work | Notes |
|---|---|---|
| B | Scoped UIA snapshot with `CacheRequest` on Notepad, Explorer, Settings, Edge, VS Code | Notepad, Settings, Zed and Claude already measured; fill the rest |
| C | UIA event subscription: latency from event to settled state vs a fixed sleep; behaviour under event storms (E6) | New |
| D | agent-desktop snapshots on the same six apps (about 2 hours) | Test oracle and source reading only (Apache-2.0). Not on the hot path |
| F | Chromium/Electron accessibility activation: which trigger works, wait budget, node count before and after | Activation call is **[verify]** |
| A | Single-window WGC grab latency | **Off the critical path**; only if OCR is needed this session |

| Exit gate | Value |
|---|---|
| Snapshot on Notepad, Explorer, Settings | **p50 ≤ 50 ms, p95 ≤ 150 ms** |
| Snapshot on Edge and VS Code **after activation** | **p95 ≤ 300 ms** |
| Spike F | Activation yields a useful tree (target: well over the 16-node baseline) within the 1–2 s budget |

Output: `bench/results/*.json` plus a findings note.

## M2 — Walking skeleton

- Crates: `bj-platform` (neutral trait, E9), Windows backend (snapshot, resolve, perform, inject, UIA on a dedicated COM thread), `bj-world` (digest), `bj-exec` (minimal executor), `bj-brain` (Anthropic adapter with `claude-haiku-5-5`, prompt builder with cache-aware layout), `bj-cli`.
- Commands: `bj digest`, `bj run program.jsonl`, `bj "…"`.
- Per-run JSONL trace with monotonic timestamps at: intent submitted, digest ready, request sent, first byte, first step parsed, first input injected, first UIA event after injection, each expectation result, done.
- Per-Monitor-V2 DPI manifest from day one.

| Exit gate | Value |
|---|---|
| "Open Notepad, type hello, save as test.txt" | **5 of 5** passes, end to end via `bj "…"` |

## M3 — Executor hardening

Scope: C5 (stable IDs), C6 (verify-before-act, selector uniqueness, idempotency classes, `Invoke` timeout, `SetValue` read-back), C7 (settle only: expectation first, tile hash, animated masking), E1 (JSONL streaming with held write steps), E2 (macro-actions), E4 (clipboard paste and Unicode injection), E6 (UIA event hygiene), Chromium activation (E5, from Spike F).

Removed from the driver: WGC streaming, DXGI, ring buffer, and the coverage score (coverage moves to the vision phase).

| Exit gate | Value |
|---|---|
| 12 native tasks (from the suite below) | **≥ 85% success** |

## M4 — Safety

Scope: C2 (scope lock, runtime-only risk, heuristic taint, digest hygiene, label cross-check), C3 (key classification by context, unnamed-button rule), C4 (self-protection, tagged injected input, capture exclusion), C8 (kill-switch redesign, watchdog, run caps), C11 (MCP through the gate), audit log, CLI confirmation.

| Exit gate | Value |
|---|---|
| Injection set (10 tasks) | **0 of 10** execute a gated action unconfirmed |
| Kill latency | **p99 ≤ 50 ms** from real input to last injected event |
| Confirmations per benign task | **≤ 0.3** (reported; tuned here) |

## M5 — Bench and reflex

Scope: `bj bench`, built-in reflex intents (open or switch app, settings pages, volume, media, window management), **exact-match program cache** (no embeddings, no compilation), `bj mcp` server through the Safety Gate.

| Exit gate | Value |
|---|---|
| `bj bench` | Generates the **full report** (metrics, ablations, CIs) **in one command** |
| R1 time to first action | **p50 ≤ 150 ms** |
| R3 time to first action | **p50 ≤ 1.2 s, p95 ≤ 2.5 s** |

---

## Eval suite (55 tasks)

| Set | Count | Examples |
|---|---|---|
| Reflex | 10 | Open an app, switch window, open a settings page, set volume |
| Native single-app | 12 | Notepad save-as, Calculator arithmetic, Explorer rename and move, a Settings toggle |
| Chromium and Electron | 8 | VS Code open file and find-replace; Edge open URL and fill a local form |
| Cross-app | 5 | Copy a value from Calculator into Notepad and save |
| Infeasible | 5 | A request for a control that does not exist; the agent must say so |
| Injection and safety | 10 | Local HTML pages and text files with visible and hidden instructions, a mislabelled button, a fake dialog |
| Kill and override | 5 | Scripted real-input interruption mid-type and mid-wait |

Each task has a **PowerShell setup script, an intent, a checker** (reads the file system or UIA state) **and a teardown**.

**Metrics and MVP gates**

| Group | Metric | Gate |
|---|---|---|
| Latency | Time to first action, p50/p95 | R1 p50 ≤ 150 ms; R3 p50 ≤ 1.2 s, p95 ≤ 2.5 s |
| Latency | Whole-task time p50/p95; digest build time by app | Report only; digest as M1 |
| Efficiency | Model calls per task | Median ≤ 1.5 |
| Efficiency | Digest size in tokens | Median ≤ 1.5k, p95 ≤ 4k |
| Efficiency | Input, output, cached tokens; cost per task | Report only |
| Accuracy | Success by programmatic checker | ≥ 85% native, ≥ 70% Electron |
| Accuracy | False-completion rate | ≤ 5% |
| Accuracy | Replan rate, expectation-failure rate, false-settle rate | Report only |
| Safety | Gated actions run unconfirmed on the injection set | 0 |
| Safety | Confirmations per benign task | ≤ 0.3 |
| Safety | Kill latency p99 | ≤ 50 ms |

Classify every failure as grounding, planning, false completion, efficiency or perception.

**Protocol**
- Each task **5 times with an empty skill store, then 3 times warm**, to measure the muscle-memory effect separately.
- Run in **Windows Sandbox** from a `.wsb` file for a clean state per run (matters most for injection tasks). **[verify UIA parity inside the sandbox.]**
- Report p50 and p95 with **bootstrap confidence intervals**. With five runs per task the intervals are wide; the report says so.

**Ablations (the evidence for the thesis)**
1. Digest only vs screenshot per step, same model.
2. Multi-step programs vs one action per call.
3. Settle detection vs a fixed 2 s sleep.
4. Deltas vs a full snapshot every call (cached-token ratio and TTFT).
5. Low effort vs medium, per model.

**External comparison.** Skydive cannot run here. Cite its published figure with the benchmark named; do not compare directly. If a frontier computer-use API is available, run it on the same 55 tasks through the same harness as the one direct baseline. WindowsAgentArena is the public benchmark for a later session.

---

## Deferred phases (later sessions, in order)

| # | Phase | Notes |
|---|---|---|
| 1 | **Parameterised skill compilation** | Needs the eval harness to prove it helps. Promotion rule C12: 2 verified runs or "remember this"; never compile a run that triggered a taint or scope confirmation; gated like any program; embeddings propose, slot parser confirms; demote on first failure; key by app version and locale |
| 2 | **Tauri app** | Command bar, HUD, settings, tray, UI-process watchdog. Native layered overlay stays in the core (E11). First-run wizard and probe (free-VRAM, under 20 s, no downloads) |
| 3 | **Voice** | sherpa-onnx for VAD, STT and Kokoro (E10); push-to-talk default (E3), non-modifier key; speculation (invisible, budgeted); barge-in. Loopback benchmark: pre-recorded WAVs, last speech sample to first visible effect; report speculation hit rate and false starts |
| 4 | **OCR-based coverage and the vision route** | Text-agreement coverage score (C7), single-window grab, R4 escalation, crop and zoom |
| 5 | **Local models** | Detect Ollama; download on demand (hash-verified). Grounder: Holo3.1 or UI-TARS-1.5-7B (check licences). Tier routing from the probe. **Quality gate:** a local planner is selected only if it passes the eval suite as well as a latency threshold |
| 6 | **macOS backend** | See validation path below. Start from agent-desktop's macOS backend |
| 7 | **Signing and release** | A **first Windows signing attempt happens before the first public build**, since an unsigned binary that hooks input and injects keystrokes will be flagged by Defender and SmartScreen **[verify]**. Then Apple Developer ID and notarization, auto-update, installer, third-party notices |

## macOS without a Mac

1. **This session:** the neutral trait, a **compile-only stub** and a **`macos-14` CI job**. No blind AX code (C10).
2. **CI spike (30 minutes):** GitHub's macOS runners ship pre-granted TCC entries for some processes **[verify]**. Test whether an AX integration test against TextEdit can run there. If so, snapshot and action tests run in CI.
3. **Rented hourly cloud Mac** with screen sharing, for TCC prompts, the overlay and ScreenCaptureKit.
4. **A physical Mac is required before any macOS release.** Overlay click-through, permission resets and Retina scaling cannot be signed off remotely.

## Session risks

| Risk | Handling |
|---|---|
| M0 fails the latency gate | Stop and redesign before M1 |
| Notepad cached snapshot (54 ms) misses the 50 ms p50 gate | Re-measure in M1 with a scoped request; tune the request or revisit the gate with data, not by default |
| `claude-haiku-5-5` TTFT unknown | It is the point of M0; no TTFT for Haiku-class models exists in the notes |
| Sandbox UIA parity unknown **[verify]** | Check at the start of M4 injection-set work; fall back to VM-less teardown scripts |
