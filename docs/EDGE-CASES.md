# Edge cases: hearing, the window on top, closing, series of tasks

Each case below comes from real use (the diary of 17 Dec 2026) or from thinking through how it can go
wrong. Every case has a test. The **Test** column says which one:

- **unit**: `bw.cmd test -p bj-exec -p bj-gui -p bj-platform -p bj-voice -p bj-brain`
- **close**: `python tests/live/closetest.py 3`. Live, against Tk test windows only.
- **voice**: `python tests/live/voicetest.py`. Windows voices speak the phrases (Indian English Ravi
  and Heera, British George), clean and with room noise; Whisper hears them.
- **speed**: `python tests/live/speedtest.py 3`. A fake AI (`tests/live/fakeai.py`, no API calls) that is
  slow or repeats itself on purpose; measures how fast Stop works.
- **e2e**: `python tests/live/e2e.py 3`. The real app hears a sentence through its microphone input
  and acts on the test windows.
- **code**: checked by reading the code path; no automated test drives it yet.

The live tests set `BJ_TEST_ONLY_PIDS`. With it, bungeejump refuses to activate, type into, move or
close any window that does not belong to a test process. The tests never touch your own windows.

Last run (17 Dec 2026):

| Suite | Result |
|---|---|
| unit | 69/69 |
| close | 45/45 (3 rounds × 15) |
| voice | 3 rounds × 114 clips: 113 right, 1 asked first, 0 wrong |
| e2e | 9/9 (3 rounds × 3) |
| speed | 15/15 (3 rounds × 5); Stop took 14-34 ms |
| hearing | 27/27 (3 rounds × 9) with the real AI (Haiku) on test windows; misheard words reach the right button |

## 1. Hearing: speech to words

The speech recognizer is Whisper large-v3-turbo (5-bit, q5_0) on the GPU. Silero detects when you
start and stop speaking. Unsure sentences get a second, more careful decode.

| # | Case | Before | Now | Test |
|---|---|---|---|---|
| 1.1 | "Claude" heard as "cloud", "clog", "clod" | Offered "Cloudflare One Client" each time | Sound-alike match: "cloud" and "clog" pick Claude (0.95 / 0.98) | unit, voice |
| 1.2 | "ChatGPT" heard as "charge gpt", "charged gpt", "chargipity" | Asked "Did you say…?", then guessed | Fixed to "chatgpt" before routing | unit, voice |
| 1.3 | "status bar" heard as "status quo", "shades bar", "shed spar" | Planner hunted for a "status quo" layer | Fixed to "status bar" | unit |
| 1.4 | "new chat" heard as "new chart" while ChatGPT or Claude is in front | Planner asked "chart in Figma or Paint?" | "chart" becomes "chat" in chat apps only | unit |
| 1.5 | "Align it to the top" heard as "I'll end it to the top" | Dropped as chatter | Fixed to "align it to the top" | unit |
| 1.6 | Your own app names | Static spelling hints only | Hints also list the apps you open most by voice (from your diary) | code |
| 1.7 | Very noisy, unclear words ("Open Claude" → "Open Flood") | Could run the wrong words | Marked unsure: "Did you say…?" before acting | voice |
| 1.8 | Said "no" to "Did you mean Cloudflare?" | Asked the same question again (4 times in one session) | Not offered again this session; the next try goes to the next likely name or the planner | unit |
| 1.9 | Opening an app whose ID is under a known folder ("{6D80…}\Cloudflare\…exe") | "cannot open …" | Opened through the Apps folder | code fix |

## 2. Is it a command? (hands-free, no wake word)

| # | Case | Before | Now | Test |
|---|---|---|---|---|
| 2.1 | "Subject to be hello", "Body could be welcome to the team", "Subject has hello" | Ignored as chatter | "set the subject to hello", and so on | unit, voice |
| 2.2 | "Elaborate the body", "Expand the canvas", "Enlarge the canvas" | Ignored | Commands (more action words: expand, enlarge, rewrite, center, …) | unit, voice |
| 2.3 | "Let's go" → "go"; "Right?"; "Open, yes"; "Like a dick sister" | Ran as commands | Ignored: one-word commands come from a short list ("stop", "undo", "enter", "close", …); "like" needs "this video", "the post", …; "right/left/up/down" need "click", "half", "a bit", … | unit, voice |
| 2.4 | "It still haven't aligned" right after a request | Ignored | Marks the last request as not working and retries it (90 s window) | unit |

## 3. The window "on top"

"Close it", "minimize it", "align that" and most requests act on the **app window in front**.

| # | Case | Now | Test |
|---|---|---|---|
| 3.1 | Several apps stacked on top of each other | The one in front (topmost); never one underneath | close, e2e |
| 3.2 | bungeejump's own window or a card has the focus when you speak | The app window you had in front just before (tracked 5 times a second) | code |
| 3.3 | The taskbar, Start, search, notifications, task view or desktop has the focus | Skipped; the topmost real app window. These are never closed (closing the taskbar opens "Shut down Windows") | unit |
| 3.4 | The focus went to a hidden window (an app's last window just closed) | Skipped; the topmost visible window | close (series case) |
| 3.5 | A console or terminal is in front | Skipped, as before | code |
| 3.6 | The Claude app is in front | The app acts on Claude when you ask (before, it skipped Claude and closed the window below). The `bj` command line still leaves Claude alone. | code |

## 4. Closing

| # | Says | Does | Test |
|---|---|---|---|
| 4.1 | "close it", "close this", "close that", "close the window", "close the app" | Closes the window in front | close, e2e |
| 4.2 | "close the top one", "close the app on top", "close the one in front", "close whatever is on top" | Same | close, e2e |
| 4.3 | "close Chrome" with 3 Chrome windows | Only the topmost Chrome window | close |
| 4.4 | "close OtherApp" while a different app is on top | That app's window, not the one on top | close |
| 4.5 | "quit Chrome", "close all Chrome windows" | Every window of that app, and nothing else | close |
| 4.6 | Misheard name ("close crome", "close bjtestap") | The open app that sounds like it, picked by the name that matched (title or process). Several apps can share one process (Chrome web apps, Store apps), so this never closes "all windows of chrome.exe" | close |
| 4.7 | "close Spotify" when Spotify is not open | "Spotify isn't open". Nothing is closed and the AI is not called | close |
| 4.8 | "close the tab", "close the stab", "close tap" | Ctrl+W in the window in front; the window stays | close |
| 4.9 | "close this bubble", "close the popup", "close the sidebar", "close the cookie banner" | The planner looks at the screen and finds its close button (before: "no this bubble window is open") | unit |
| 4.10 | "close everything", "close all windows" | Asks first ("close 4 windows (A, B, …)?"), then closes each. "No" closes nothing | close |
| 4.11 | "close the other windows", "close everything except this" | Asks first, then keeps the one in front | close |
| 4.12 | "close it and then close it" | Closes the top window, then the next one that comes to the front | close |
| 4.13 | "Close it" said while another request is still running | Runs after it, on the window in front at that time (often the one that request opened) | design |

## 5. Series of tasks

| # | Says | Does | Test |
|---|---|---|---|
| 5.1 | "close it and open Paint" | Two simple steps, no AI call | unit |
| 5.2 | "open Notepad, then type hello" | Opens it (no AI), then the planner types in the new window | unit |
| 5.3 | "open Chrome then new tab then go to YouTube" | Three simple steps, no AI | unit |
| 5.4 | "draw a house, tree and garden", "search for salt and pepper", "send hi to Pavan and Ravi" | One task; the split happens only where the next part starts with an action word | unit |
| 5.5 | "put the status bar in frame 4 and align that to the top" | One planner request; "that" points back at the first part | unit |
| 5.6 | A step fails part-way ("close Spotify and open Paint" when Spotify is not open) | Stops there and says why; does not carry on blindly | code |
| 5.7 | Commands said one after another while busy | Queued and run in order (as before) | — |
| 5.8 | The same request said again while the first is still queued or running ("align the status bar to the top" twice) | Done once: "Already on it" | unit |
| 5.9 | Simple repeats ("scroll down", "scroll down") | Both run; repeats are meant | code |

## 6. Keys

| # | Says | Does | Test |
|---|---|---|---|
| 6.1 | "Enter", "press enter", "hit return" | Presses Enter. No AI call; before, this took 6 planner calls and 13 s | unit, voice |
| 6.2 | "escape", "press esc", "press tab", "press space", "press backspace" | That key | unit |
| 6.3 | "show desktop", "minimize everything" | Win+D | unit |

## 7. Stop, speed, and showing that it is working

From a real session (17 Dec, 20:32): "select drafts" took 12.8 s and 8 AI calls, Stop took up to 3 s to
take effect, and a request said while another ran started right after Stop.

| # | Case | Before | Now | Test |
|---|---|---|---|---|
| 7.1 | Stop while the AI is still answering | Waited for the AI's next line (up to 3 s) | Stops in under 50 ms; the AI's late answer is dropped | speed |
| 7.2 | Stop between steps of a streamed program, or during a wait step | Up to the length of the wait (5 s) | Under 50 ms | speed |
| 7.3 | Stop, then what you said while it ran | Ran right after the stop | Dropped: Stop stops everything queued too | code |
| 7.4 | A step changes the window, just not as the AI guessed ("New File" where it expected "Untitled") | Counted as a failure after a 3 s wait, then a slow "thinking" retry | Counted as done; it looks at the screen again (2 s wait at most) | speed |
| 7.5 | A step really fails | Every retry used slow thinking mode (+1-3 s per call) | The first retry looks at a screenshot; thinking mode only from the second failure | code |
| 7.6 | The AI repeats the same steps round after round | Ran until its call budget ran out | Told once; stopped on the third time with "I kept doing the same steps…" | speed |
| 7.7 | The AI wants a web lookup before trying anything ("select drafts") | 2.4 s lookup first | Told to try from the screen first; lookups only after a try fails, or when you ask how to do something | code |
| 7.8 | Is it working or stuck? | "Thinking…" with no clock | A running clock first, then what it is doing and the last step done: "4s · checking the screen… · did: click “Drafts”". Pressing Stop shows "stopping…" at once | GUI check |
| 7.9 | A request said while another runs | The bar showed the waiting one ("starting…") and hid the one running | The bar shows the one running | code |

## 8. A word misheard as a sound-alike: read it from the screen

`tests/live/hearing.py` runs the real AI against test windows with real buttons (one like a profile
picker: Asha, Ravi, Guest; one like a mail app: Inbox, Drafts, New draft, Settings). Only the
test windows can be touched, and no screenshots are sent.

| # | Case | Before | Now | Test |
|---|---|---|---|---|
| 8.1 | "open first profile" heard as "open fast profile", "post profile", "open push profile" in a profile picker | "I don't see a profile called fast profile… which one?", or "Did you mean FastCopy?" | Opens the first profile | hearing |
| 8.2 | "click new draft" heard as "click on new graph"; "settings" as "sittings"; "drafts" as "drops" | Asked "I don't see a graph" | Presses New draft, Settings, Drafts | hearing |
| 8.3 | How the AI knows | It did not know the words came from speech | A spoken request is marked SPOKEN, with the words Whisper was least sure of (lowest token probability under 0.5, or where its two readings disagree) marked UNSURE. The AI reads a word that does not fit the screen as the nearest-sounding word or button that does, and acts; it asks only when two readings both fit. Typed requests are taken as written | unit, hearing |
| 8.4 | After acting on its reading | Looked for the misheard words again ("push profile is not on this screen") and failed or asked | Keeps its reading and checks the result by it | hearing |
| 8.5 | "open <something> profile/tab/page/chat/draft/folder…" that sounds like an app ("fast profile" ~ FastCopy) | "Did you mean FastCopy?" | A part of an app, not an app: the AI looks for it on the screen | unit |
| 8.6 | Controls: "open the second profile", "open guest profile", "click inbox" | The second-profile case pressed the right button, then thought it had not worked and kept going (16 s, failed). A button's id pointed at a different element after the window rebuilt itself | Fixed: a button counts as gone when the window no longer has one with its name. Done in 1-2.5 s | hearing |
| 8.7 | How often words are flagged | - | 5 of 57 noisy recordings had unsure words, and they were the right ones ("Open to load" for "Open Claude": "to", "load") | voice |

## Known limits

- Very noisy rooms or mumbled brand names can still be misheard. Those sentences are marked unsure,
  and the app asks "Did you say…?" before acting. A headset microphone helps most.
- A larger speech model would hear accents and brand names better, at about a quarter-second more
  per sentence: Whisper large-v3 (full, not turbo), 5-bit, about 1.1 GB. It is not downloaded yet.
- "Close it" said while another request is still running acts after that request ends, on whatever
  is in front then (4.13). Usually that is what was meant, because the previous request opened it.
