# Testing bungeejump on Windows

A checklist for a full pass over the desktop app. Tick each box; for anything that fails, note what you said or
typed, what you expected and what happened, then send the log (see "Reporting a problem").

## 0. Setup

- [ ] Run `bungeejump.exe` from the test folder (it has `models\` and the CUDA DLLs next to it). Quit any other
      copy of bungeejump first (tray icon → Quit), so you are testing this one.
- [ ] Task Manager shows **two** `bungeejump.exe` processes: the window (~150 MB) and its speech recognizer
      (~1.8 GB, the GPU model). That is expected: speech runs in its own process.
- [ ] Only one copy runs at a time: start it a second time and the first one comes forward; no second pill appears.
- [ ] First run opens the welcome (4 steps). To see it again later: `bungeejump.exe --onboarding`.

## 1. Onboarding

- [ ] Step 1 "Hi, I'm bungeejump.": the character is large, **Let's go** moves on; the field shrinks smoothly.
- [ ] Step 2 "First, pick my brain.": pick **Claude**, paste a key, **Connect** → green check and "N models".
- [ ] A wrong key shows "did not accept this key" (red), the character shakes; fixing the key and pressing **Check again** works.
- [ ] **Ollama** with Ollama not running: "not running on this computer", within ~4 s, no freeze.
- [ ] **More providers…** shows LM Studio, OpenRouter, Gemini, Groq, DeepSeek, custom.
- [ ] **Get a key** opens the provider's page in your browser.
- [ ] **Skip: simple commands still work** goes on without an AI.
- [ ] Step 3 "Say something.": the level bars move with your voice; what you say appears; the microphone list and
      **Always / After "Bungee"** work.
- [ ] Step 4 "You're all set.": the example cards and Ctrl Alt Space keys show; **Start listening** turns into the pill.
- [ ] **Back** works on every step; closing mid-way and restarting brings the welcome back until it is finished.

## 2. The pill (top of the screen)

- [ ] The microphone icon on the pill pauses (it shows a slash); click again to resume. The waves icon next to
      it turns hands-free on/off (teal when on). The full window has a Paused · Listening · Hands-free switch.
- [ ] Paused means nothing at all: talk, say "Bungee …", hold the talk key, say "stop": nothing happens. A task
      that was running stops the moment you pause. Quit and restart: still paused (same for hands-free).
- [ ] It sits top centre, always on top, never steals focus (keep typing in Notepad while it changes).
- [ ] No box or shadow around it on a light and on a dark wallpaper.
- [ ] Drag moves it; the position is kept after a restart. Double-click opens the full window.
- [ ] While you speak: teal, your words appear live; then light teal (understanding), then the step it is doing.
- [ ] Done: bounce and time. Failure: coral, shake, and a reason you can understand.
- [ ] Click the character: it reacts. Paused (grey, flat): a click wakes it.
- [ ] Tray icon: menu opens the window, pauses/resumes, quits.
- [ ] Ctrl+Alt+Space: "listen now" (the next sentence counts even with the wake word on); pressed while
      listening it pauses.

## 3. Voice commands (say them, no keyboard)

Simple (no AI, should feel instant):
- [ ] "open Notepad", "open Calculator", "open Spotify" (or another installed app)
- [ ] "switch to Chrome", "minimize this", "maximize this"
- [ ] "set the volume to 30", "volume up", "mute"
- [ ] "open Bluetooth settings"
- [ ] "open Gmail in Chrome", "search Arijit Singh on YouTube", "go to amazon.in"
- [ ] Hinglish: "Notepad kholo", "volume badhao"

With the AI:
- [ ] "in Notepad type hello world"
- [ ] "draft an email to Ravi about Friday's meeting": text written, compose window open, **not sent**
- [ ] "draft an email" (nothing else): an **empty** compose opens and it asks "What should it say?". The pill
      shows the question with a 30 s countdown. Answer without the wake word ("tell Ravi the meeting moved to
      Monday"): the open draft gets filled in, not sent. Typing the answer works too. "never mind" drops it.
- [ ] "in Calculator compute 125 into 8"
- [ ] "turn on dark mode" (Settings app)
- [ ] "play some game": picks a game you have and says which

Chatter must be ignored:
- [ ] Talk normally ("I was telling my friend about the movie…"): nothing happens.
- [ ] Wake word on (Settings): only "Bungee, …" sentences act.

## 3b. Talk key (default: Caps Lock)

- [ ] Hold Caps Lock, say "open Notepad", let go: it runs, no wake word needed. The pill says "Listening…"
      while you hold it. Caps Lock itself does not toggle (Shift+Caps Lock still does).
- [ ] Hold it, say "open", pause a second, say "Notepad", let go: one command ("open Notepad"); a pause
      while holding does not cut you off, and it starts the moment you let go (no waiting for silence).
- [ ] Hold it and give a command while another task is still running: it says "Next: …" and runs it after.
- [ ] While paused the key does nothing either; resume first (switch, microphone, or Ctrl+Alt+Space).
- [ ] Double-press quickly: "Hands-free on". Every sentence is a command now; double-press again to stop.
- [ ] Settings > Listening > Talk key: click the key cap, press Right Alt (or F8…): it changes right away.
      Esc while it says "Press a key…" cancels. "Turn off" disables it.
- [ ] Onboarding step 2 ("Say something") has the talk key and "When should I listen?" > "Only with the key".
- [ ] "Only listen with the key" on: normal talking and even "Bungee, …" are ignored unless you hold the key
      or hands-free is on.

## 3c. On-screen glow

- [ ] While it works, a soft teal/blue light runs along your screen's edges; it fades when the task ends.
      Settings > Doing > "Glow while working" turns it off.
- [ ] Before each click a glowing ring lands on the target with a small bounce and a dark label above it; on
      the next step the ring flies over to the next target.
- [ ] Windows "Animation effects" off (Settings > Accessibility > Visual effects): things only fade, nothing moves.
- [ ] Screenshots (Win+Shift+S) do not show the glow.

## 3d. Windows, longer tasks and memory

- [ ] Open Chrome so the "Who's using Chrome?" profile window is in front, say "close it" (or "close Chrome"):
      the small profile window closes, the main Chrome window stays.
- [ ] "Move this window to a quarter of the screen", "snap left", "put Chrome in the top right corner",
      "move it to the center", "move it to the other monitor" (with two screens): instant, no AI used.
- [ ] Chrome on a New Tab: "open YouTube" loads in that tab (no second tab). On YouTube: "search for Arijit
      Singh songs" searches in the same tab, without asking "OK to open youtube.com?". "Open new tab" opens one
      (no AI). On any other page, "open Gmail" opens a new tab so the page you were on stays.
- [ ] "Compose" in Gmail asks who and what; answer only "to Pavan": it fills Pavan and asks "What should it
      say?" instead of writing an email for you.
- [ ] "Quit Notepad" (on a test Notepad, not one with your notes): every Notepad window closes (asks to save).
- [ ] Longer task: "subscribe to Veritasium on YouTube". The pill shows "step 1 of 3 · Open the channel…", and
      the window's Now page shows the steps ticking off on the right. Before acting it shows "Thinking…",
      "Using what I know: …" or "Checking it worked…" under the caption.
- [ ] "Remember my brand is Acme" -> "Got it". Then "open my brand's Instagram": it uses Acme without
      asking. "What do you know about me?" reads the list. "Forget my brand" removes it.
- [ ] Settings > "What I know about you": the list, Forget, and a box to add facts (Enter to save).
- [ ] After a mistake say "that's wrong", then what went wrong: next time a similar request uses that lesson
      (Settings shows "Lessons from your corrections: 1").

## 3e. Browsing by voice, questions, corrections, languages

- [ ] YouTube: search, open a video, say "go back": you land on the search results (one page back), not the
      YouTube home page. "Go back twice", "go forward", "refresh" work too, instantly.
- [ ] With Gmail, Zoho Mail and YouTube open as tabs: "go to the Zoho tab", "go to Zoho Mail in Chrome",
      "go to the tab which says Zoho" switch to it (even if it hears "joho"). Unsure: it asks which tab.
      "Go to the second tab", "next tab", "reopen closed tab" also work.
- [ ] "Go to Spotify" with no Spotify tab or app: it opens open.spotify.com instead of saying "no app called".
- [ ] "Scroll down", "go to the top", "zoom in" / "make it bigger", "copy", "paste", "undo", "take a
      screenshot": instant, no AI.
- [ ] On YouTube: "how many views does this video have?" The answer appears as a card at the top of the screen. On a weather page:
      "what's the weather here?"
- [ ] During a longer task, say "no, the other one" or "make it bigger": the pill shows "Steering: …" and the
      task changes course instead of finishing the old plan first.
- [ ] Settings > Language: pick "Kannada" (or "Any language"), hold the talk key and give a command in
      Kannada, e.g. "ಹೊಸ ಟ್ಯಾಬ್ ತೆರೆಯಿರಿ" (open a new tab). Switch back to English afterwards.

## 3f. No talking back: text on the screen, camera, designs

- [ ] bungeejump never speaks. Answers, problems and questions appear as a dark card near the top of the
      screen; a long answer makes the card taller, and it stays up long enough to read.
- [ ] A risky step ("Should I press Send in …?") or "Did you say …?" shows Yes / No buttons on the card:
      click one, or say yes / no. The bungeejump window does not pop up for it.
- [ ] Hold up some fingers and ask "how many fingers can you see?" The camera light blinks for about a second
      and the answer appears on the card. Also try "what am I holding?" (Windows Settings > Privacy > Camera
      must allow desktop apps.)
- [ ] "Let's play rock paper scissors": Rock… Paper… Scissors… Shoot! counts down on screen; show your hand
      on "Shoot!" and keep it there a moment; the card says what you played, what it played and who won.
- [ ] Figma: open an iPhone frame and say "add the status bar of an iPhone here". It selects the frame and pastes
      a complete status bar (9:41, signal, wifi, battery) as editable layers. If Figma does not take the paste,
      it imports the same design with Place image (Ctrl+Shift+K). Then "make it white" or "add a notch" changes it.
- [ ] Typing a size into Figma's W/H fields and pressing Enter no longer asks "may send?".
- [ ] Running memory: in Figma, "add a status bar to frame 4", then "align that to the top", then "make it white":
      each one works on the status bar without naming it again. If something did not happen, just say "it still
      hasn't moved": it tries again another way and looks at the canvas before saying it is done.
- [ ] Paint: "draw a house, tree and garden" pastes one finished picture (sky, sun, house with roof, door and
      windows, tree, grass with flowers) in a few seconds instead of scribbling strokes; your clipboard is kept.
- [ ] "Put the paint canvas to fullscreen" maximizes Paint (words naming the window in front work).
- [ ] Something it may not know ("in Paint turn on gridlines", "in VS Code set the default terminal to PowerShell"):
      if unsure it shows "Looking up how to …", searches the web once, then does it. Asking again is instant
      (answers are kept in howto.jsonl for 60 days).
- [ ] Figma's X/Y/W/H boxes: "set its width to 300" changes the layer (the value is typed and Enter pressed).
- [ ] "Remove everything except the circle" in Figma deletes without asking "Should I key delete?" each time;
      anywhere else, a question it already asked in the same request is not asked again.
- [ ] While it waits for an answer ("What should it say?"), saying a new command ("open the camera app") runs
      that command instead of being taken as the answer.

## 4. Stopping and safety

- [ ] During a long task press **Esc**: it stops within a moment; the pill says why.
- [ ] Say **"stop"** during a task: it stops.
- [ ] Click **Stop** on the pill: it stops.
- [ ] Settings → stop on takeover on: move the mouse or type during a task → it stops ("you took over").
- [ ] Risky step (send, delete, pay, install): the pill turns black with **Yes / No**; "no" cancels; "yes" goes on.
- [ ] Mumbled command: "Did you say …?" appears; answer by voice or click.
- [ ] It never types into a terminal window, and never acts on its own window.

## 5. Full window

- [ ] Now / History / Usage / Settings tabs; the underline slides; pages slide in.
- [ ] Type a command in the box on **Now** and press Enter.
- [ ] **History** lists this session's requests with times; **Usage** shows today's cost and tokens.
- [ ] Settings → **AI provider** shows "Using …"; switching provider/model takes effect on the next command
      without restarting. **Replace / Remove** key work. "Use the .env settings instead" works.
- [ ] Every setting applies at once and survives a restart (microphone, wake word, double-check, live captions,
      end-of-sentence pause, small model, spoken replies, Do it / Guide me / Dry run, outline targets, background).
- [ ] Minimize / maximize / close (close returns to the pill); drag the top strip; resize from edges.
- [ ] Maximized on a second monitor (if you have one): nothing cut off.

## 6. Robustness

- [ ] Unplug the microphone while running: the pill says it went away and it waits; plug it back in and within a few
      seconds it says "Microphone is back." and listens again. Picking another mic in Settings also works.
- [ ] Crash recovery: in Task Manager end the big (~1.8 GB) `bungeejump.exe`. The pill says "Voice stopped
      unexpectedly. Restarting it…" and listening resumes within ~10 s; the window never closes.
- [ ] Quit from the tray: **both** `bungeejump.exe` processes are gone from Task Manager.
- [ ] No internet: simple commands still work; AI commands fail with a clear message, no hang.
- [ ] Leave it running for an hour+ with normal talking around: both processes stay roughly level in Task Manager
      (window ~150 MB, speech ~1.8 GB); neither keeps climbing. The log also notes memory every 10 minutes and
      after each task (`[mem …]`, `[task …] … memory N MB`).
- [ ] CPU when quiet: a few % at most for each process. While people talk the window uses more (it animates
      the words at your screen's refresh rate).
- [ ] Sleep / wake the PC: it keeps listening afterwards.

## 7. Diary (so failures can be looked into)

- [ ] Everything you do is written to `%LOCALAPPDATA%\bungeejump\diary.jsonl` (Settings > About > "Open diary"):
      what it heard, what it ran, how it ended, questions and voice/mic trouble. Long sentences it ignored are
      stored only as a word count.
- [ ] When something goes wrong, say **"that's wrong"** or **"that didn't work"**: it says "What went wrong?";
      your next sentence is saved as the note. Or hover a row in History and click "Didn't work?".
- [ ] Settings > Doing > "Keep a diary" turns it off.

## Reporting a problem

- Log: `%LOCALAPPDATA%\bungeejump\logs\bungeejump.log` (errors, crashes, memory, and one line per sentence it
  heard: command or not, how sure, how fast; never the words themselves). The previous log is `bungeejump.old.log`.
- Each run's steps: `%LOCALAPPDATA%\bungeejump\traces\` (newest file) and `audit.jsonl` next to it.
- Note the time, what you said, and what the pill showed. Traces can contain window titles: look before sharing.
