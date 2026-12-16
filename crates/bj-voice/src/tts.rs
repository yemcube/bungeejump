//! Spoken replies (Windows SAPI, macOS `say`) on their own thread. The microphone is muted while speaking so
//! bungeejump does not hear itself.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
pub struct Speaker {
    tx: Option<Sender<String>>,
}

impl Speaker {
    /// `mute` is set while speaking (pass the Listener's mute flag).
    pub fn new(mute: Arc<AtomicBool>, enabled: bool) -> Speaker {
        if !enabled {
            return Speaker { tx: None };
        }
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || speak_loop(rx, mute));
        Speaker { tx: Some(tx) }
    }

    pub fn disabled() -> Speaker {
        Speaker { tx: None }
    }

    pub fn say(&self, text: &str) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(text.to_string());
        }
    }
}

#[cfg(windows)]
fn speak_loop(rx: Receiver<String>, mute: Arc<AtomicBool>) {
    use windows::core::HSTRING;
    use windows::Win32::Media::Speech::{ISpVoice, SpVoice, SPF_IS_NOT_XML};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(v) = CoCreateInstance::<_, ISpVoice>(&SpVoice, None, CLSCTX_ALL) else {
            eprintln!("[voice] text-to-speech is not available");
            for _ in rx {}
            return;
        };
        let _ = v.SetRate(2);
        for text in rx {
            mute.store(true, Ordering::SeqCst);
            let _ = v.Speak(&HSTRING::from(text), SPF_IS_NOT_XML.0 as u32, None);
            // Let the room echo die down before listening again.
            std::thread::sleep(Duration::from_millis(250));
            mute.store(false, Ordering::SeqCst);
        }
    }
}

#[cfg(target_os = "macos")]
fn speak_loop(rx: Receiver<String>, mute: Arc<AtomicBool>) {
    // The system voice through `say` (the one chosen in System Settings → Accessibility → Spoken
    // Content), a little faster than its default, like the Windows voice.
    for text in rx {
        let text = text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        mute.store(true, Ordering::SeqCst);
        let r = std::process::Command::new("/usr/bin/say")
            .args(["-r", "205", "--"])
            .arg(&text)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if r.is_err() {
            eprintln!("[voice] text-to-speech is not available");
        }
        // Let the room echo die down before listening again.
        std::thread::sleep(Duration::from_millis(250));
        mute.store(false, Ordering::SeqCst);
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn speak_loop(rx: Receiver<String>, _mute: Arc<AtomicBool>) {
    for _ in rx {}
}
