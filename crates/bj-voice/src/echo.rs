//! Sound from the computer's own speakers (a video, music, a call) reaches the microphone and
//! would be read as speech. [`Played`] keeps how loud the speakers were, chunk by chunk (on
//! Windows from a loopback recording of the default output), and [`judge`] compares an
//! utterance's loudness, 20 ms at a time, with it: the speakers' sound rises and falls with
//! what was played, a person talking over it does not.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Frame length of the loudness tracks.
pub const FRAME_MS: u64 = 20;
/// The microphone hears the speakers up to 300 ms late (room, audio buffers)...
const LEAD: usize = 15;
/// ...and the two clocks may disagree by 200 ms the other way.
const TAIL: usize = 10;
const FLOOR_DB: f32 = -70.0;
/// Speakers this loud (dBFS) count as playing.
const PLAYING_DB: f32 = -50.0;

/// What the speakers had to do with an utterance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Speakers {
    /// Nothing was playing.
    #[default]
    Quiet,
    /// Something played while it was said: it may be in it.
    Playing,
    /// It is the speakers' sound alone.
    Only,
}

/// How loud the speakers were, chunk by chunk (the last 30 s).
#[derive(Default)]
pub struct Played {
    /// (start, end, mean square) of each chunk played.
    chunks: VecDeque<(Instant, Instant, f32)>,
}

impl Played {
    pub fn push(&mut self, end: Instant, dur: Duration, power: f32) {
        let start = end.checked_sub(dur).unwrap_or(end);
        self.chunks.push_back((start, end, power));
        while self.chunks.front().is_some_and(|c| end.duration_since(c.1) > Duration::from_secs(30)) {
            self.chunks.pop_front();
        }
    }

    /// Loudness (dB) of `n` frames from `from`; silence where nothing was played.
    pub fn frames(&self, from: Instant, n: usize) -> Vec<f32> {
        let mut sum = vec![0.0f32; n];
        let mut cnt = vec![0u32; n];
        let frame = Duration::from_millis(FRAME_MS);
        let end = from + frame * n as u32;
        for &(s, e, p) in self.chunks.iter().filter(|c| c.1 > from && c.0 < end) {
            let first = s.saturating_duration_since(from).as_millis() as usize / FRAME_MS as usize;
            let last = (e.saturating_duration_since(from).as_millis() as usize).saturating_sub(1) / FRAME_MS as usize;
            for k in first..=last.min(n - 1) {
                sum[k] += p;
                cnt[k] += 1;
            }
        }
        sum.iter().zip(&cnt).map(|(&s, &c)| if c == 0 { FLOOR_DB } else { db(s / c as f32) }).collect()
    }
}

fn db(power: f32) -> f32 {
    (10.0 * power.max(1e-12).log10()).clamp(FLOOR_DB, 0.0)
}

/// Loudness (dB) of 16 kHz audio per frame.
pub fn envelope(audio: &[f32]) -> Vec<f32> {
    let n = (crate::RATE as u64 * FRAME_MS / 1000) as usize;
    audio.chunks_exact(n).map(|f| db(f.iter().map(|x| x * x).sum::<f32>() / n as f32)).collect()
}

fn pearson(a: &[f32], b: &[f32]) -> Option<f32> {
    let n = a.len() as f32;
    let (ma, mb) = (a.iter().sum::<f32>() / n, b.iter().sum::<f32>() / n);
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        sab += (x - ma) * (y - mb);
        saa += (x - ma) * (x - ma);
        sbb += (y - mb) * (y - mb);
    }
    (saa > 1e-3 * n && sbb > 1e-3 * n).then(|| sab / (saa * sbb).sqrt())
}

/// Judge `audio`, which started at `start`, against what was played.
pub fn judge_audio(played: &Played, audio: &[f32], start: Instant) -> Speakers {
    let mic = envelope(audio);
    let from = start.checked_sub(Duration::from_millis(FRAME_MS * LEAD as u64)).unwrap_or(start);
    let p = played.frames(from, mic.len() + LEAD + TAIL);
    judge(&mic, &p)
}

/// `mic`: the utterance's loudness per frame; `played`: the speakers' from `LEAD` frames before
/// it to `TAIL` frames after it.
pub fn judge(mic: &[f32], played: &[f32]) -> Speakers {
    let n = mic.len();
    if n < 10 || played.len() < n + LEAD + TAIL {
        return Speakers::Quiet;
    }
    let loud = played[LEAD / 2..LEAD / 2 + n].iter().filter(|&&d| d > PLAYING_DB).count();
    if loud * 4 < n {
        return Speakers::Quiet;
    }
    // The delay at which the microphone follows the speakers best.
    let (mut best, mut at) = (-1.0f32, 0);
    for k in 0..=LEAD + TAIL {
        if let Some(c) = pearson(mic, &played[k..k + n]) {
            if c > best {
                best = c;
                at = k;
            }
        }
    }
    if best < 0.6 {
        return Speakers::Playing;
    }
    // Does the speakers' sound explain every frame? Model the room's echo (a word dies away over
    // ~100 ms) and the level the microphone hears it at; count frames well above that: a voice.
    let mut q = played[at..at + n].to_vec();
    for i in 1..n {
        q[i] = q[i].max(q[i - 1] - 3.0);
    }
    let mut gaps: Vec<f32> = mic.iter().zip(&q).filter(|(_, &p)| p > PLAYING_DB).map(|(m, p)| m - p).collect();
    if gaps.len() < 5 {
        return Speakers::Playing;
    }
    gaps.sort_by(|a, b| a.total_cmp(b));
    let offset = gaps[gaps.len() / 4];
    let mut sorted = mic.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let floor = sorted[n / 10];
    let own = mic.iter().zip(&q).filter(|(&m, &p)| m - (p + offset).max(floor) > 8.0).count();
    if own <= 3 {
        Speakers::Only
    } else {
        Speakers::Playing
    }
}

/// Record the default output's loudness into `played` (Windows: WASAPI loopback).
#[cfg(windows)]
pub fn open_loopback(played: std::sync::Arc<std::sync::Mutex<Played>>) -> anyhow::Result<cpal::Stream> {
    use anyhow::{anyhow, bail, Context};
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let dev = host.default_output_device().ok_or_else(|| anyhow!("no speakers"))?;
    let sup = dev.default_output_config().context("speaker config")?;
    let cfg = sup.config();
    let (ch, rate) = (cfg.channels as usize, cfg.sample_rate as f32);
    macro_rules! stream {
        ($t:ty, $conv:expr) => {{
            let played = played.clone();
            dev.build_input_stream::<$t, _, _>(
                cfg.clone(),
                move |data: &[$t], _| {
                    if data.is_empty() {
                        return;
                    }
                    let power = data.iter().map(|&s| {
                        let x: f32 = $conv(s);
                        x * x
                    }).sum::<f32>() / data.len() as f32;
                    let dur = Duration::from_secs_f32((data.len() / ch.max(1)) as f32 / rate);
                    played.lock().unwrap().push(Instant::now(), dur, power);
                },
                |_e| {},
                None,
            )?
        }};
    }
    let stream = match sup.sample_format() {
        cpal::SampleFormat::F32 => stream!(f32, |s: f32| s),
        cpal::SampleFormat::I16 => stream!(i16, |s: i16| s as f32 / 32768.0),
        cpal::SampleFormat::I32 => stream!(i32, |s: i32| s as f32 / 2147483648.0),
        f => bail!("unsupported speaker sample format {f:?}"),
    };
    stream.play().context("start speaker recording")?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A word-like loudness pattern: bursts and gaps.
    fn speech(seed: u32, n: usize) -> Vec<f32> {
        let mut s = seed.wrapping_mul(2654435761);
        let mut out = vec![];
        while out.len() < n {
            s = s.wrapping_mul(1103515245).wrapping_add(12345);
            let len = 4 + (s >> 16) as usize % 12;
            let loud = (s >> 8) % 3 != 0;
            for i in 0..len {
                out.push(if loud { -22.0 - ((i * 7 + (s as usize >> 4)) % 9) as f32 } else { -68.0 });
            }
        }
        out.truncate(n);
        out
    }

    fn power_add(a: f32, b: f32) -> f32 {
        10.0 * (10f32.powf(a / 10.0) + 10f32.powf(b / 10.0)).log10()
    }

    #[test]
    fn speakers_alone_mixed_and_quiet() {
        let n = 60;
        let played = speech(1, n + LEAD + TAIL);
        // The microphone hears it 4 frames later, 20 dB down, over a quiet room.
        let echo: Vec<f32> = (0..n).map(|i| power_add(played[i + LEAD - 4] - 20.0, -62.0)).collect();
        assert_eq!(judge(&echo, &played), Speakers::Only);
        // Someone speaks over it, louder than the echo.
        let voice = speech(9, n);
        let mixed: Vec<f32> = (0..n).map(|i| power_add(echo[i], voice[i] + 8.0)).collect();
        assert_eq!(judge(&mixed, &played), Speakers::Playing);
        // Nothing played.
        let quiet = vec![FLOOR_DB; n + LEAD + TAIL];
        assert_eq!(judge(&voice, &quiet), Speakers::Quiet);
    }

    #[test]
    fn played_chunks_become_frames() {
        let mut p = Played::default();
        let t0 = Instant::now();
        for i in 1..=10u32 {
            p.push(t0 + Duration::from_millis(10 * i as u64), Duration::from_millis(10), if i <= 4 { 0.01 } else { 0.0 });
        }
        let f = p.frames(t0, 6);
        assert!((f[0] + 20.0).abs() < 0.1 && (f[1] + 20.0).abs() < 0.1, "{f:?}");
        assert_eq!(f[3], FLOOR_DB);
        assert_eq!(f[5], FLOOR_DB);
    }
}
