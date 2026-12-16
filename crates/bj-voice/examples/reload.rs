//! Memory check: load the Whisper model, decode once, drop it; repeat. Private memory should stay flat.
//! `cargo run --release -p bj-voice --example reload -- models/ggml-large-v3-turbo-q5_0.bin 8`

#[cfg(windows)]
fn private_mb() -> f64 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32);
        c.PrivateUsage as f64 / 1048576.0
    }
}
#[cfg(not(windows))]
fn private_mb() -> f64 {
    0.0
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let model = std::path::PathBuf::from(args.get(1).map(String::as_str).unwrap_or("models/ggml-large-v3-turbo-q5_0.bin"));
    let n: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(8);
    let gpu = bj_voice::GPU_BUILD;
    println!("start: private {:.0} MB (gpu {gpu})", private_mb());
    for i in 1..=n {
        let mut tr = bj_voice::Transcriber::load(&model, gpu)?;
        let _ = tr.transcribe(&vec![0.0f32; 16000 * 2], true)?;
        let loaded = private_mb();
        drop(tr);
        std::thread::sleep(std::time::Duration::from_millis(300));
        println!("load {i}: loaded {loaded:.0} MB, after drop {:.0} MB", private_mb());
    }
    Ok(())
}
