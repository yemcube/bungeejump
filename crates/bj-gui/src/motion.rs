//! Motion: every animated value in the app is a damped spring stepped by the real frame time.
//!
//! * Speed never depends on the frame rate: a slow PC that drops a frame just takes a bigger
//!   (sub-stepped, so still stable) step, and the motion lands at the same moment.
//! * Springs keep their velocity when the target changes mid-flight, so interrupted motion
//!   (hovering in and out quickly, a new caption word) bends smoothly instead of restarting.
//! * Nothing repaints once every spring has settled: idle costs no CPU or GPU.
//! * Windows' "Animation effects" setting off (reduced motion) makes every spring jump to its
//!   target, except the character's reaction to your voice, which carries meaning.

use eframe::egui::{self, Color32, Id};

/// How a spring feels: stiffness (pull towards the target) and damping (friction).
/// Critical damping is 2·sqrt(stiffness); less than that overshoots.
#[derive(Clone, Copy, Debug)]
pub struct Feel {
    pub stiffness: f32,
    pub damping: f32,
}

impl Feel {
    /// UI state (hover, press, focus): quick, no overshoot.
    pub const SNAPPY: Feel = Feel { stiffness: 620.0, damping: 50.0 };
    /// Layout and colour: calm, no overshoot.
    pub const SMOOTH: Feel = Feel { stiffness: 210.0, damping: 29.0 };
    /// Things that arrive (indicators, knobs, new rows): a small, friendly overshoot.
    pub const BOUNCY: Feel = Feel { stiffness: 380.0, damping: 23.0 };
    /// The character and bumps: elastic like a bungee cord, but done in about a second
    /// (damping ratio ~0.39: one clear rebound, a small second one, then still; the old 0.32
    /// wobbled on for over two seconds and read as jitter).
    pub const ELASTIC: Feel = Feel { stiffness: 420.0, damping: 16.0 };
    /// A head shake ("no"): about 4 Hz, three readable swings, still within ~0.7 s.
    pub const SHAKE: Feel = Feel { stiffness: 640.0, damping: 15.0 };
    /// Text and panels arriving: a quick ease-out with no visible overshoot (bouncing text
    /// reads as cheap; the bounce belongs to the character).
    pub const EMERGE: Feel = Feel { stiffness: 300.0, damping: 30.0 };
    /// Slow drifts (big numbers counting up).
    pub const GENTLE: Feel = Feel { stiffness: 70.0, damping: 16.5 };
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
}

impl Spring {
    pub fn new(v: f32) -> Spring {
        Spring { value: v, velocity: 0.0, target: v }
    }

    /// Advance by `dt` seconds (sub-stepped at 240 Hz so stiff springs stay stable on slow frames).
    pub fn step(&mut self, dt: f32, feel: Feel) {
        let tol = self.eps();
        self.step_within(dt, feel, tol);
    }

    /// Like [`Spring::step`], but at rest (snapped onto the target) once both the distance and
    /// the speed per second are under `tol`. For values in known units (the character's grid),
    /// so motion nobody can see stops costing frames.
    pub fn step_within(&mut self, dt: f32, feel: Feel, tol: f32) {
        let mut left = dt.clamp(0.0, 0.1);
        while left > 0.0 {
            let h = left.min(1.0 / 240.0);
            let a = feel.stiffness * (self.target - self.value) - feel.damping * self.velocity;
            self.velocity += a * h;
            self.value += self.velocity * h;
            left -= h;
        }
        if self.settled_within(tol) {
            self.value = self.target;
            self.velocity = 0.0;
        }
    }

    fn eps(&self) -> f32 {
        (1e-3 * self.target.abs().max(1.0)).min(0.2)
    }

    pub fn settled(&self) -> bool {
        self.settled_within(self.eps())
    }

    pub fn settled_within(&self, tol: f32) -> bool {
        (self.target - self.value).abs() < tol && self.velocity.abs() < tol * 4.0
    }

    pub fn kick(&mut self, velocity: f32) {
        self.velocity += velocity;
    }
}

#[derive(Clone, Copy)]
struct Slot {
    spring: Spring,
    frame: u64,
}

fn reduced_key() -> Id {
    Id::unique("motion-reduced")
}

/// Frame time for animation: the measured frame time, but never a huge jump after an idle pause.
pub fn dt(ctx: &egui::Context) -> f32 {
    ctx.input(|i| i.stable_dt).clamp(1.0 / 500.0, 1.0 / 20.0)
}

/// Whether Windows asks for reduced motion (Settings › Accessibility › Animation effects off).
pub fn reduced(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(reduced_key())).unwrap_or(false)
}

pub fn read_system_setting(ctx: &egui::Context) {
    #[cfg(windows)]
    let off = unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
        let mut on = windows::core::BOOL(1);
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok() && !on.as_bool()
    };
    #[cfg(not(windows))]
    let off = false;
    ctx.data_mut(|d| d.insert_temp(reduced_key(), off));
}

fn with_slot<R>(ctx: &egui::Context, id: Id, init: f32, f: impl FnOnce(&mut Spring) -> R) -> R {
    let frame = ctx.cumulative_frame_nr();
    let mut slot = ctx.data(|d| d.get_temp::<Slot>(id)).unwrap_or(Slot { spring: Spring::new(init), frame });
    let r = f(&mut slot.spring);
    slot.frame = frame;
    ctx.data_mut(|d| d.insert_temp(id, slot));
    r
}

/// A value that springs towards `target`. Starts at `target` the first time it is seen.
pub fn animate(ctx: &egui::Context, id: Id, target: f32, feel: Feel) -> f32 {
    animate_from(ctx, id, target, target, feel)
}

/// Like [`animate`], but the first time it is seen it starts at `from` (an entrance).
pub fn animate_from(ctx: &egui::Context, id: Id, from: f32, target: f32, feel: Feel) -> f32 {
    let frame = ctx.cumulative_frame_nr();
    let reduced = reduced(ctx);
    let dt = dt(ctx);
    let mut moving = false;
    let frame_seen = ctx.data(|d| d.get_temp::<Slot>(id)).map(|s| s.frame);
    let v = with_slot(ctx, id, from, |s| {
        s.target = target;
        if reduced {
            *s = Spring::new(target);
        } else if frame_seen != Some(frame) {
            s.step(dt, feel);
        }
        moving = !s.settled();
        s.value
    });
    if moving {
        ctx.request_repaint();
    }
    v
}

/// Give a spring a push (units per second), e.g. a bump when something finishes.
pub fn kick(ctx: &egui::Context, id: Id, velocity: f32) {
    if reduced(ctx) {
        return;
    }
    with_slot(ctx, id, 0.0, |s| s.kick(velocity));
    ctx.request_repaint();
}

/// Jump to a value with no motion (a new entrance starts from here).
pub fn set(ctx: &egui::Context, id: Id, value: f32) {
    with_slot(ctx, id, value, |s| *s = Spring::new(value));
}

/// A colour that springs towards `target` (each channel; calm, no overshoot).
pub fn color(ctx: &egui::Context, id: Id, target: Color32, feel: Feel) -> Color32 {
    let [r, g, b, a] = target.to_srgba_unmultiplied();
    let ch = |i: u8, v: u8| animate(ctx, id.with(i), v as f32, feel).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_unmultiplied(ch(0, r), ch(1, g), ch(2, b), ch(3, a))
}

/// Where a staged entrance stands at `now`: it starts `delay` seconds after `t0` (a choreographed
/// sequence: the character first, then the title, then the rest). Returns the spring target and,
/// while it still waits, when to wake up. Reduced motion never waits.
pub fn stage_target(now: f64, t0: f64, delay: f32, reduced: bool) -> (f32, Option<f64>) {
    let at = t0 + delay as f64;
    if reduced || now >= at {
        (1.0, None)
    } else {
        (0.0, Some(at))
    }
}

/// A 0..1 entrance that starts `delay` seconds after `t0` (app time, `ctx.input(|i| i.time)`).
/// Reset it to 0 with [`set`] to play it again.
pub fn staged(ctx: &egui::Context, id: Id, t0: f64, delay: f32, feel: Feel) -> f32 {
    let now = ctx.input(|i| i.time);
    let (target, wake) = stage_target(now, t0, delay, reduced(ctx));
    if let Some(at) = wake {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64((at - now).max(0.0)));
    }
    animate_from(ctx, id, 0.0, target, feel)
}

/// Smooth step for mapping a spring's 0..1 onto other ranges without overshoot.
pub fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(feel: Feel, hz: f32, secs: f32) -> (Spring, f32) {
        let mut s = Spring::new(0.0);
        s.target = 1.0;
        let mut peak = 0.0f32;
        for _ in 0..(hz * secs) as usize {
            s.step(1.0 / hz, feel);
            peak = peak.max(s.value);
        }
        (s, peak)
    }

    #[test]
    fn every_feel_settles_exactly() {
        for feel in [Feel::SNAPPY, Feel::SMOOTH, Feel::BOUNCY, Feel::ELASTIC, Feel::GENTLE, Feel::SHAKE, Feel::EMERGE] {
            let (s, _) = run(feel, 60.0, 4.0);
            assert!(s.settled(), "{feel:?} still moving after 4 s");
            assert_eq!(s.value, 1.0, "{feel:?} should snap onto its target once settled");
        }
    }

    #[test]
    fn bouncy_overshoots_snappy_does_not() {
        assert!(run(Feel::BOUNCY, 60.0, 2.0).1 > 1.02);
        assert!(run(Feel::SNAPPY, 60.0, 2.0).1 < 1.005);
    }

    #[test]
    fn same_motion_at_any_frame_rate() {
        // Substepping makes 30, 60 and 144 Hz trace the same curve.
        let at = |hz: f32| {
            let mut s = Spring::new(0.0);
            s.target = 1.0;
            for _ in 0..(hz * 0.2).round() as usize {
                s.step(1.0 / hz, Feel::BOUNCY);
            }
            s.value
        };
        let (a, b, c) = (at(30.0), at(60.0), at(144.0));
        assert!((a - b).abs() < 0.03 && (b - c).abs() < 0.03, "{a} {b} {c}");
    }

    /// Time until a spring kicked from rest stays within 1 % of its kick's peak.
    fn ring_time(feel: Feel) -> f32 {
        let mut s = Spring::new(0.0);
        s.kick(100.0);
        let (mut peak, mut last_big) = (0.0f32, 0.0f32);
        for f in 0..600 {
            s.step(1.0 / 240.0, feel);
            peak = peak.max(s.value.abs());
            if s.value.abs() > 0.01 * peak {
                last_big = f as f32 / 240.0;
            }
        }
        last_big
    }

    #[test]
    fn elastic_and_shake_ring_out_quickly() {
        // Character motion should read as one gesture, not a long wobble.
        assert!(ring_time(Feel::ELASTIC) < 1.0, "elastic rings {} s", ring_time(Feel::ELASTIC));
        assert!(ring_time(Feel::SHAKE) < 0.75, "shake rings {} s", ring_time(Feel::SHAKE));
    }

    #[test]
    fn emerge_has_no_visible_overshoot() {
        assert!(run(Feel::EMERGE, 60.0, 2.0).1 < 1.01);
        // ...and is mostly there within a quarter second.
        assert!(run(Feel::EMERGE, 60.0, 0.25).0.value > 0.85);
    }

    #[test]
    fn step_within_rests_sooner_but_still_on_target() {
        let frames = |tol: Option<f32>| {
            let mut s = Spring::new(0.0);
            s.kick(300.0);
            for f in 0..2000 {
                match tol {
                    Some(t) => s.step_within(1.0 / 60.0, Feel::ELASTIC, t),
                    None => s.step(1.0 / 60.0, Feel::ELASTIC),
                }
                if s.velocity == 0.0 && s.value == 0.0 {
                    return f;
                }
            }
            panic!("never rested");
        };
        assert!(frames(Some(0.05)) < frames(None));
    }

    #[test]
    fn stages_start_in_order_and_reduced_motion_never_waits() {
        let (k, wake) = stage_target(10.0, 10.0, 0.3, false);
        assert_eq!(k, 0.0);
        assert!((wake.unwrap() - 10.3).abs() < 1e-6);
        assert_eq!(stage_target(10.31, 10.0, 0.3, false).0, 1.0);
        assert_eq!(stage_target(10.0, 10.0, 0.3, true), (1.0, None));
    }
}
