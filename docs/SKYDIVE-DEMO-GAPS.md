# Skydive demo vs bungeejump

What OpenAI's Skydive does in "OpenAI Skydive Live Demo & Use Cases" (youtube.com/watch?v=nZ7w6HxRoNU),
and where bungeejump stands. Status as of commit after 9c706f3 (windows-hardening).

| # | In the demo | bungeejump |
|---|---|---|
| 1 | "Minimize this", "maximize Chrome", "make this the right half" | Works (instant reflexes) |
| 2 | "Open Chrome in my demo profile" | Missing: opening a named Chrome profile |
| 3 | "You opened it on the other display, bring it to the center display" | Partial: "other monitor" works; monitors by name (left/center/right) do not |
| 4 | "Create four windows TL/TR/BL/BR with Maps, Pixabay music, weather.com, my notes" | Untested: needs the planner to open and place four windows in one request |
| 5 | Google Maps traffic from A to B; "what's the weather in Bangalore?" | Partial: web steps work; spoken answers from the screen are new (`{"answer":…}`) |
| 6 | YouTube channel, second video, "how many views?" | Works: navigation + spoken answer |
| 7 | "Open a train search site", "search Bangalore to Mysore" | Planner; works in principle, not measured |
| 8 | "I can't see that text, make that bigger" | Works: "zoom in" / "make it bigger" reflex |
| 9 | Webcam: "can you see me? how many fingers?", rock-paper-scissors | New: a webcam photo goes to the planner (`{"do":"camera"}`, or automatically for camera questions); rock-paper-scissors counts down on screen |
| 10 | "Make your text bigger" (the assistant's own captions) | Missing (size of the new on-screen card is fixed) |
| 10b | Talks back by drawing text on the screen, not speaking | New: no speech at all; answers, problems and yes/no questions (with clickable buttons) are drawn on a card |
| 10c | Designing in a canvas app (Figma status bar) | New: the planner writes the design as SVG and pastes it (`paste_svg`), with Place-image import as a fallback |
| 11 | Region screenshot of a Meet tile, "open it in Photoshop" | Partial: screenshot key only; no framing a region or "open this file in an app" |
| 12 | ChatGPT app: write an image prompt and run it while doing other work | Partial: typing works; tasks do not run in parallel |
| 13 | Photoshop: remove background, new canvas, place image, text, fonts, kerning, gradient map, mask | Missing in practice: pro apps expose little to accessibility; needs a screenshot + pointer loop and likely a stronger model than Haiku |
| 14 | DaVinci Resolve: cut scenes, verify cuts, combine clips, drop an audio track, undo, play/pause | Missing in practice (same reason) |
| 15 | Corrections mid-task: "no, up, up", "not that font", "change it" | New: speech during a task steers the running planner |
| 16 | Commands in Kannada | New: Settings > Language (Whisper large-v3-turbo transcribes; the planner reads any language) |
| 17 | Settings: model speed (default / fastest), mouse speed, custom instructions | Partial: memory and lessons act as instructions; no speed picker |
| 18 | "Please complete the human check" (Cloudflare) | Same as Skydive: hands it to the user |
