//! One photo from the webcam (Windows Media Foundation), for questions about the user
//! ("how many fingers can you see?") and games (rock, paper, scissors).
//!
//! The camera is opened only for the photo and closed right after: its light is on for about a
//! second, and nothing is kept or sent anywhere but to the planner that asked for it.

use anyhow::{anyhow, bail, Context, Result};
use std::time::{Duration, Instant};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

/// A photo from the first camera as PNG, scaled so it is at most `max_w` pixels wide.
/// Waits for the camera's exposure to settle (its first frames are dark).
pub fn photo(max_w: u32) -> Result<(Vec<u8>, u32, u32)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_LITE).context("Media Foundation is not available")?;
        let out = grab(max_w);
        let _ = MFShutdown();
        out
    }
}

unsafe fn grab(max_w: u32) -> Result<(Vec<u8>, u32, u32)> {
    let mut attrs: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut attrs, 1)?;
    let attrs = attrs.ok_or_else(|| anyhow!("no attributes"))?;
    attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut n = 0u32;
    MFEnumDeviceSources(&attrs, &mut list, &mut n).context("could not list cameras")?;
    let mut devices: Vec<IMFActivate> = vec![];
    if !list.is_null() {
        for i in 0..n as usize {
            if let Some(a) = std::ptr::read(list.add(i)) {
                devices.push(a);
            }
        }
        CoTaskMemFree(Some(list as *const _));
    }
    let Some(dev) = devices.into_iter().next() else {
        bail!("no camera found on this PC");
    };
    let source: IMFMediaSource = dev.ActivateObject().map_err(|e| {
        // E_ACCESSDENIED: Settings > Privacy & security > Camera blocks desktop apps.
        if e.code().0 as u32 == 0x8007_0005 {
            anyhow!("Windows blocks the camera for desktop apps (Settings > Privacy & security > Camera)")
        } else {
            anyhow!("the camera could not be opened (it may be in use by another app): {e}")
        }
    })?;
    let result = read_frame(&source, max_w);
    let _ = source.Shutdown();
    let _ = dev.ShutdownObject();
    result
}

unsafe fn read_frame(source: &IMFMediaSource, max_w: u32) -> Result<(Vec<u8>, u32, u32)> {
    let mut ra: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut ra, 1)?;
    let ra = ra.ok_or_else(|| anyhow!("no attributes"))?;
    // Let the reader convert whatever the camera gives (MJPG, NV12, YUY2) to RGB32.
    ra.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
    let reader = MFCreateSourceReaderFromMediaSource(source, &ra)?;
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mt = MFCreateMediaType()?;
    mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
    reader.SetCurrentMediaType(stream, None, &mt).context("the camera cannot give RGB frames")?;
    let cur = reader.GetCurrentMediaType(stream)?;
    let size = cur.GetUINT64(&MF_MT_FRAME_SIZE)?;
    let (w, h) = ((size >> 32) as u32, (size & 0xFFFF_FFFF) as u32);
    if w == 0 || h == 0 {
        bail!("the camera reported no frame size");
    }
    // A negative stride means the rows come bottom-up.
    let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or(w as i32 * 4);
    let t0 = Instant::now();
    let mut first: Option<Instant> = None;
    let mut last: Option<Vec<u8>> = None;
    loop {
        let mut flags = 0u32;
        let mut sample: Option<IMFSample> = None;
        reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))?;
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 || flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break;
        }
        if let Some(sample) = sample {
            let buf = sample.ConvertToContiguousBuffer()?;
            let mut p: *mut u8 = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut p, None, Some(&mut len))?;
            if !p.is_null() && len as usize >= (w * h * 4) as usize {
                last = Some(std::slice::from_raw_parts(p, len as usize).to_vec());
            }
            let _ = buf.Unlock();
            let f = *first.get_or_insert_with(Instant::now);
            // Auto exposure needs most of a second after the first frame.
            if last.is_some() && f.elapsed() >= Duration::from_millis(900) {
                break;
            }
        }
        if t0.elapsed() > Duration::from_secs(6) {
            break;
        }
    }
    let raw = last.ok_or_else(|| anyhow!("the camera gave no picture"))?;
    Ok(to_png(&raw, w, h, stride, max_w)?)
}

/// BGRX rows (top-down when `stride` > 0) to an RGB PNG at most `max_w` wide (box filter).
fn to_png(raw: &[u8], w: u32, h: u32, stride: i32, max_w: u32) -> Result<(Vec<u8>, u32, u32)> {
    let k = w.div_ceil(max_w.max(1)).max(1);
    let (ow, oh) = (w / k, h / k);
    let row = stride.unsigned_abs() as usize;
    let at = |x: u32, y: u32| -> usize {
        let yy = if stride < 0 { h - 1 - y } else { y };
        yy as usize * row + x as usize * 4
    };
    let mut rgb = Vec::with_capacity((ow * oh * 3) as usize);
    for oy in 0..oh {
        for ox in 0..ow {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for dy in 0..k {
                for dx in 0..k {
                    let i = at(ox * k + dx, oy * k + dy);
                    b += raw[i] as u32;
                    g += raw[i + 1] as u32;
                    r += raw[i + 2] as u32;
                }
            }
            let n = k * k;
            rgb.extend_from_slice(&[(r / n) as u8, (g / n) as u8, (b / n) as u8]);
        }
    }
    let mut png = vec![];
    {
        let mut enc = png::Encoder::new(&mut png, ow, oh);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header()?;
        wr.write_image_data(&rgb)?;
    }
    Ok((png, ow, oh))
}
