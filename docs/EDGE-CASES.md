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

Last run (18 Dec 2026):

| Suite | Result |
|---|---|
| unit | 75/75 |
| undo | 30/30 (3 rounds × 10), no AI |
| close | 15/15 |
| voice | 114 clips: 113 right, 1 asked first, 0 wrong. With an unrelated screen as context: 113 right, 1 wrong ("Open Claude" in noise heard as "Open to load") |
| context | 66 clips (11 phrases × 3 voices, clean and noisy): right words 35/66 without screen context, 52/66 with it; silence, hiss and noise stayed empty (0/3 made-up words) |
| e2e | 3/3 |
| speed | 5/5 |
| hearing | 54/54 (2 × 3 rounds × 9) with the real AI (Haiku) on test windows |
| pop-ups | AI cases 6/6 (3 rounds × 2) in an isolated Edge; reading an open dropdown list 2/3 (the miss is the test's own timing) |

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

## 9. Undo, reopen, redo, again

bungeejump remembers the last 8 things it did (for 5 minutes; a closed window can be reopened for 30)
and how to take each back. `tests/live/undotest.py` runs these on test windows, without the AI.

| # | Says | Does | Test |
|---|---|---|---|
| 9.1 | "close it" … "open it again" / "reopen it" / "bring it back" / "restore what I closed" | Opens the closed app again (a browser: its window, then ctrl+shift+t for the tab) | undo |
| 9.2 | "undo" / "undo that" / "take it back" | Takes back the last thing it did: a window it opened is closed, a closed one reopened, a tab closed or reopened, back/forward and zoom reversed, a minimized or maximized window restored, the volume put back | undo |
| 9.3 | "undo the last two things" / "undo twice" / "undo 3 times" | Takes back that many, newest first | undo |
| 9.4 | "undo" after a request the AI did (typing, a change in an app) | The AI is told what that request did and undoes it in the app (usually ctrl+z once per change) | unit |
| 9.5 | "undo" with nothing remembered | Presses ctrl+z in the window in front | undo |
| 9.6 | "redo" | Does again what was just undone; with nothing undone, ctrl+y | undo |
| 9.7 | "do it again" / "again" / "once more" / "repeat that" | Runs the last request again | undo |
| 9.8 | "open it again" with nothing closed | Says so instead of guessing an app called "it again" | undo |
| 9.9 | "minimize it" / "maximize the app" | A quick step (no AI) that "undo" can restore | undo |

## 10. Pop-ups, dropdowns and hover menus on websites

`tests/live/poptest.py` opens a test page in Edge with its own empty profile and no extensions
(never your browser or profile) and closes it after each case.

| # | Case | Before | Now | Test |
|---|---|---|---|---|
| 10.1 | A dropdown list, menu or pop-up card that the browser shows as a separate window (Chrome, Edge, most apps) | Not read: the AI picked "Row C" again and again without seeing the options and ran out of tries (a cinema seat booking) | Pop-up windows of the same app over the window are read too, after a line saying a pop-up is open; its items follow | pop-ups |
| 10.2 | A page dropdown (`<select>`) | Same | The AI clicks it, reads the options, and picks one | pop-ups |
| 10.3 | A menu that appears only while the mouse rests on something ("More options", a video's ⋮ menu, a hover card) | No way to show it | New "hover" step: rests the mouse on the element, then reads the screen again | pop-ups |
| 10.4 | Edge and Chrome build a page's element list only when first asked; the first read held only the browser's own buttons | The AI saw no page and asked for screenshots until it gave up | When a Chromium page shows up empty, it is read again (up to 1.5 s, once per page) | pop-ups |

## 11. Longer series of tasks

| # | Case | Before | Now | Test |
|---|---|---|---|---|
| 11.1 | A task in stages (book tickets: show, seats, pay) | 6 AI rounds for the whole task: "call budget (6) exhausted" | A plan with stages gets 2 more rounds per stage (up to 16) and twice the time; reaching a new stage gives 3 more. The AI is told to plan such tasks and to stop before paying unless asked | code |
| 11.2 | "open terminal" | "no window for terminal appeared within 8 s": Windows Terminal starts as wt.exe but its window belongs to WindowsTerminal.exe | Finds the window | code |
| 11.3 | "stop" said when nothing is running | Ran as a new AI request | "Nothing is running." ("stop the music" still runs) | code |
| 11.4 | After pressing the right button for a misheard word, the AI looked for the misheard word again and asked ("no 'drops' here") | 2 of 27 | The AI is told it already acted on its reading of the unsure words, and judges by that | hearing |

## 12. Hearing with the screen as context

Whisper reads a short "previous text" before each sentence. bungeejump now puts there, besides the
app names you open by voice: the window in front, up to 30 names on it (buttons, links, tabs, list
items) and your last 2 requests. It is rebuilt when you start speaking and when the window in front
changes. It never leaves the PC (it goes to the local speech model only); password fields and names
with "@" are left out. Set `BJ_VOICE_NO_CONTEXT=1` to turn it off.

| # | Case (spoken by Windows voices, clean and noisy) | Without | With |
|---|---|---|---|
| 12.1 | "Pick the show in Gachibowli" on a showtimes page | Gachiboli, Gachiboyli (0/6) | Gachibowli (6/6) |
| 12.2 | "Select row Charlie" on a seat picker | "Rocholly", "raw Charlie" (2/6) | 6/6 |
| 12.3 | "Switch to Penpot" with Penpot on screen | "Pen Put", "Pinport", "PaintBot" (1/6) | 4/6 |
| 12.4 | "Open Instamart" in Swiggy | 3/6 | 5/6 |
| 12.5 | A made-up name: "Open Zenvora profile" on a profile picker | 2/6 | 4/6 (2 more were "Zenvorah", which still matches the button) |
| 12.6 | A hard name: "Click on Mrwhosetheboss" | 0/6 | 0/6: context helps only when the sound is close |
| 12.7 | Words not on the screen ("scroll down a bit", "play Arijit Singh on Spotify" in Gmail) | Unchanged: not pulled toward the screen's words | |
| 12.8 | Silence, hiss, room noise | Nothing | Nothing (no made-up words) |

## 13. Noise, other voices and the computer's own sound

On noise, Whisper does not stay quiet: it repeats the hint sentences it is given ("Play Arijit
Singh", "Set volume to 30"), says one word twice ("Click. Click."), or adds a video's ending
("Thank you.", "See you next time", "Link in the description"). In hands-free mode each of those
ran as a request. Now:

- Those video endings are cut from what was heard ("Zoom. See you next time." -> "Zoom.").
- A reading that copies the hints or repeats itself is dropped when the two decodes disagree and
  one word was a near guess (probability under 0.1). A clear "Set volume to 30" still works.
- A sentence Whisper starts in lower case ("and search bar.", "on top of the page.") with a low
  score is noise taken for the middle of a sentence: dropped.
- Hands-free only acts on a clear command, or on another sentence read well and agreed by both
  decodes ("first profile"), and never on a question to someone else ("What happened?").
- The speakers: bungeejump records how loud the speakers are (Windows loopback, loudness only, no
  sound is kept) and compares it with the microphone, 20 ms at a time. Sound that rises and falls
  with what was played, and nothing more, is the video or music, not you: ignored, and no live
  captions for it. You speaking over it is still heard; while something plays, hands-free needs a
  clearer command. `BJ_VOICE_NO_ECHO=1` turns this off.

| # | Case | Before | Now |
|---|---|---|---|
| 13.1 | 16 noise clips (typing, fan and hum, music, breath), no screen context | 14 made-up sentences | 1 ("Go to Amma.", unsure: the app asks) |
| 13.2 | The same with a YouTube page as screen context | 13 | 0 |
| 13.3 | 64 s of that noise through the live microphone path, wake-word mode | 3 sentences, one ran ("Open Swiggy, Zomato…") | 2 ignored sentences, nothing ran |
| 13.4 | A video's speech heard through the room (echo 100-250 ms late) | Read as speech | Ignored (6/6) |
| 13.5 | You talking over that video | Heard | Heard (5/6 when your voice is at least as loud as the video at the mic; 0/3 when much quieter) |
| 13.6 | The voice and screen-context tests | 113/114, context 52/66 | Unchanged |

## 14. Several apps, one after another

`tests/live/seqtest.py` runs request sequences across three fake apps (Zeta Notes, Orbit Player,
Quill Sketch). Each is a renamed copy of Python with its own process name, and the test's own app
list points "open Zeta Notes" at them, so opening one really starts it. Nothing else on the PC can
be touched (`BJ_TEST_ONLY_PIDS`).

| # | Case | Result |
|---|---|---|
| 14.1 | Open 3 apps one after another; the same as one sentence ("open A, then B and then C") | Opened, the last one in front |
| 14.2 | "open zeta note" (misheard), the same app twice, "open it" then "do it again" | Right app; a second window each time |
| 14.3 | Switch to the app at the bottom of a stack, a minimized app, a misheard name ("orbit layer"), an app that is not open | Brought to the front / restored / launched. Fixed: a misheard name started a second copy instead of switching |
| 14.4 | An app with an always-on-top mini window (a mini player): "close it" with another app in front | Closes the app in front, not the mini window |
| 14.5 | "close it" three times on a stack of three | One window each time, top first |
| 14.6 | "close Orbit Player" under another app; when it is not open | Closes it; nothing else closes. Fixed: names with "player" (Media Player, VLC media player) went to the AI as "close the video player" |
| 14.7 | "close Quill Sketch and Orbit Player" | Both, no AI. Fixed: went to the AI |
| 14.8 | "quit Zeta Notes" with 2 windows | Both its windows, others stay |
| 14.9 | Unsaved changes: "close it" | The app's "Save changes?" stays up for you; never answered "Don't Save" |
| 14.10 | An app that ignores closing (busy) | Not killed, no hang (under 1 s) |
| 14.11 | Minimize two then "undo the last two things"; maximize then restore; snap left; minimize then "bring it back" | All as asked |
| 14.12 | Close then "open it again"; open 2 apps, close both, "undo the last two things"; open then "undo"; close, undo, redo | Reopened by really starting the app again; undo of an open closes it |
| 14.13 | 8 requests in a row across 3 apps | Right end state, about 6 s in all |
| 14.14 | AI: "open Zeta Notes and write milk, eggs and bread"; "write hello in Zeta Notes, then switch to Quill Sketch and write world" with both open; write in the app under another one; undo what the AI typed | 16/16 (4 rounds). Fixed: with the app already open, the AI's "open the app" started a second copy and typed there; in apps whose text cannot be read, the AI typed the same text 2-3 times; the AI said "done" after the first part of a two-part sentence |
| 14.15 | AI: "click Hidden Item under More options" (a menu that opens first) | Fixed: the AI opened the menu and said "done" without clicking the item (1 in 3); it is now sent back to click it. 12/12 |

## Known limits

- Website tasks with several steps work but can be slow (3-17 s): the AI sometimes adds a check
  that cannot pass and plans again, and about 1 run in 12 does the task and then reports that it
  failed.
- An open dropdown or menu closes when another window takes the focus (a notification, a click
  elsewhere). Then the AI does not see its items and tries again or stops. Booking sites with seat maps drawn as pictures still need screenshots.
- Undo knows what bungeejump did, not what you did by hand. Undoing an AI change (typing, a setting)
  relies on the app's own ctrl+z.
- Screen context can also tip a noisy, unclear sentence the wrong way: in 1 of 114 clips (a noisy
  one) it became a wrong command instead of a question.

- Speaking much more quietly than a video playing on the speakers can get your sentence taken for
  the video. Turn it down, use headphones, or hold the talk key (held speech is always heard).
- Sequence tests use fake apps, not your real ones (opening and closing your own apps in a test
  could hit your work). Real apps that ask questions on start (sign-in, updates, "restore tabs?")
  are not covered.
- Real speech from other people in the room ("let's go") is still speech; hands-free acts on it if
  it is a clear command. Use the wake word or the talk key in a busy room.
- Very noisy rooms or mumbled brand names can still be misheard. Those sentences are marked unsure,
  and the app asks "Did you say…?" before acting. A headset microphone helps most.
- A larger speech model would hear accents and brand names better, at about a quarter-second more
  per sentence: Whisper large-v3 (full, not turbo), 5-bit, about 1.1 GB. It is not downloaded yet.
- "Close it" said while another request is still running acts after that request ends, on whatever
  is in front then (4.13). Usually that is what was meant, because the previous request opened it.
