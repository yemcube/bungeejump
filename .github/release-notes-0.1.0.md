Talk to your PC and it does the clicking. This is the first public build of BungeeJump, for 64-bit Windows.

## Get started
1. Download `BungeeJump-Windows-0.1.0.zip` below, right-click it and choose **Extract All**.
2. Open `bungeejump.exe`. It isn't signed yet, so Windows may say it "protected your PC". If you downloaded it from this page, click **More info**, then **Run anyway**.
3. Pick your AI (Claude, OpenAI, Gemini and others with your own key, or a local model with Ollama or LM Studio). You can skip this: simple commands work without AI.
4. Hold **Caps Lock**, say "open Gmail in Chrome", and let go. **Esc** stops it anytime.

## Good to know
- Speech is recognised on your PC. When a command needs AI, the words and what's on the screen go to the AI you picked.
- This build runs speech on the processor, so it needs no graphics card. It needs a processor with AVX2 (most PCs from 2015 on).
- It comes with the small English speech model. The larger, more accurate one needs an NVIDIA card and a build from source: see the README.
- There is no Mac download yet.

Something wrong? [Open an issue](https://github.com/yemcube/bungeejump/issues) with what you said and what it did.

## Checksum and credits
SHA-256: `dd107b8cc53e17822a88111a94d68fb5db33873d6f5975bb6f50ec0ee21f4da3`

Includes the Whisper base.en speech model (OpenAI, via whisper.cpp, MIT), Silero VAD (MIT), Instrument Sans (OFL 1.1) and the Microsoft Visual C++ runtime. BungeeJump is Apache-2.0.
