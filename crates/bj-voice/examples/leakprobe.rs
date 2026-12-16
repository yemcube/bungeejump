//! Memory probe: runs the speech detector and the transcriber in loops and prints private bytes,
//! to find which part grows. `cargo run --release --example leakprobe -- <models dir> <clip.wav>`

#[cfg(windows)]
fn private_mb() -> f64 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
    unsafe {
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32);
    }
    c.PrivateUsage as f64 / 1048576.0
}
#[cfg(not(windows))]
fn private_mb() -> f64 {
    0.0
}

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let dir = std::path::PathBuf::from(&a[1]);
    let clip = bj_voice::read_wav(std::path::Path::new(&a[2]))?;
    let which = a.get(3).map(String::as_str).unwrap_or("all");
    if which == "all" || which == "vad" {
        let mut vad = bj_voice::Vad::load(&dir.join("ggml-silero-v5.1.2.bin"))?;
        let frame = &clip[..512];
        println!("vad start {:.0} MB", private_mb());
        for i in 1..=60_000 {
            vad.frame(frame);
            if i % 10_000 == 0 {
                println!("vad {i:>6} frames  {:.0} MB", private_mb());
            }
        }
    }
    if which == "all" || which == "whisper" {
        let mut tr = bj_voice::Transcriber::load(&dir.join("ggml-large-v3-turbo-q5_0.bin"), true)?;
        println!("whisper start {:.0} MB", private_mb());
        for i in 1..=200 {
            tr.transcribe(&bj_voice::condition(&clip), i % 2 == 0)?;
            if i % 25 == 0 {
                println!("whisper {i:>4} runs  {:.0} MB", private_mb());
            }
        }
    }
    if which == "listener" {
        // The whole pipeline with BJ_MIC_FILE as the microphone. BJ_PROBE_NOVAD / BJ_PROBE_NOLIVE bisect.
        let mut o = bj_voice::ListenOptions::new(dir.join("ggml-large-v3-turbo-q5_0.bin"));
        if std::env::var("BJ_PROBE_NOVAD").is_err() {
            o.vad_model = Some(dir.join("ggml-silero-v5.1.2.bin"));
        }
        o.live_captions = std::env::var("BJ_PROBE_NOLIVE").is_err();
        // As the desktop app sets them.
        o.vad = bj_voice::VadConfig { silence_ms: 450, ..Default::default() };
        o.mode = bj_voice::WakeMode::Always;
        o.verify_below = 0.75;
        let l = bj_voice::Listener::start(o, Default::default())?;
        let t0 = std::time::Instant::now();
        let mut next = 0u64;
        let mut heard = 0;
        while t0.elapsed().as_secs() < 150 {
            while l.rx.try_recv().is_ok() {
                heard += 1;
            }
            if t0.elapsed().as_secs() >= next {
                println!("listener {:>3}s heard {heard:>2}  {:.0} MB", next, private_mb());
                next += 15;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    if which == "vary" {
        // Different lengths, like live captions and real sentences.
        let mut long = vec![];
        while long.len() < 16_000 * 14 {
            long.extend_from_slice(&clip);
        }
        let mut tr = bj_voice::Transcriber::load(&dir.join("ggml-large-v3-turbo-q5_0.bin"), true)?;
        println!("vary start {:.0} MB", private_mb());
        let mut seed = 7u64;
        for i in 1..=400 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let n = 11_200 + (seed >> 33) as usize % (16_000 * 12);
            tr.transcribe(&bj_voice::condition(&long[..n]), i % 3 == 0)?;
            if i % 25 == 0 {
                println!("vary {i:>4} runs  {:.0} MB", private_mb());
            }
        }
    }
    Ok(())
}
