//! The mascot: the bungeejump mark (a drop line and three rebounds ending in a dot) as a little
//! character made of springs.
//!
//! * Idle: it rests. Every few seconds it does a small gesture (the dot hops, the cord settles),
//!   then goes still again, so an idle app costs nothing between gestures.
//! * Hearing you: the rebounds swell with your voice; each one reads a slightly older sample, so
//!   speech rolls down the cord like a real wave.
//! * Thinking / working: a wave travels along the cord.
//! * Asking: the dot lifts up and hovers, like a raised hand.
//! * Done: it jumps: the whole mark drops and bounces back on its cord.
//! * Failed: it shakes its head.
//! * Paused: the cord goes slack (flat) and the dot rests; resuming springs it back to life.
//! * The dot glances towards the mouse pointer; clicking pokes it (it bounces).

use crate::motion::{Feel, Spring};
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pose {
    Idle,
    Hearing,
    Thinking,
    Working,
    Asking,
    Done,
    Failed,
    Paused,
}

/// The mark on its 256-unit grid (same geometry as the app icon).
const TOP: f32 = 40.0;
const BASE: f32 = 118.0;
const LINE_X: f32 = 44.0;
/// (centre x, radius, below the base line?)
const ARCS: [(f32, f32, bool); 3] = [(84.0, 40.0, true), (150.0, 26.0, false), (192.0, 16.0, true)];
const DOT: Pos2 = Pos2::new(208.0, BASE);
const DOT_R: f32 = 15.0;
const STROKE: f32 = 24.0;
/// Bounding box of the mark (with stroke).
const BOX: Rect = Rect { min: Pos2::new(32.0, 28.0), max: Pos2::new(224.0, 171.0) };

const ARC_FEEL: Feel = Feel { stiffness: 340.0, damping: 13.0 };
const VOICE_FEEL: Feel = Feel { stiffness: 520.0, damping: 18.0 };

pub struct Mascot {
    arcs: [Spring; 3],
    drop: Spring,
    shake: Spring,
    dot: [Spring; 2],
    travel: Spring,
    phase: f32,
    pose: Pose,
    pose_since: f64,
    next_gesture: f64,
    seed: u32,
}

impl Mascot {
    pub fn new() -> Mascot {
        Mascot {
            arcs: [Spring::new(1.0); 3],
            drop: Spring::new(0.0),
            shake: Spring::new(0.0),
            dot: [Spring::new(0.0); 2],
            travel: Spring::new(0.0),
            phase: 0.0,
            pose: Pose::Idle,
            pose_since: 0.0,
            next_gesture: 4.0,
            seed: 0x9E37_79B9,
        }
    }

    fn rand(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        (self.seed % 10_000) as f32 / 10_000.0
    }

    /// The bungee entrance: drop in from above and bounce on the cord.
    pub fn jump_in(&mut self) {
        self.drop = Spring { value: -150.0, velocity: 0.0, target: 0.0 };
        for (i, a) in self.arcs.iter_mut().enumerate() {
            a.value = 0.2;
            a.velocity = 4.0 + i as f32;
        }
    }

    /// A click on the character.
    pub fn poke(&mut self) {
        self.drop.kick(420.0);
        for a in &mut self.arcs {
            a.kick(5.0);
        }
        self.dot[1].kick(-260.0);
    }

    /// Step the springs. `level` is the voice level history (0..1, oldest first), `look` the
    /// pointer direction from the mascot (-1..1 each axis) when the pointer is near. Returns
    /// whether it still moves (and when its next idle gesture is due, as app time in seconds).
    pub fn update(&mut self, now: f64, dt: f32, pose: Pose, levels: &[f32], look: Option<Vec2>, reduced: bool) -> (bool, f64) {
        if pose != self.pose {
            self.enter(pose, now, reduced);
        }
        // Targets.
        let lvl = |back: usize| levels.len().checked_sub(1 + back).and_then(|i| levels.get(i)).copied().unwrap_or(0.0);
        let mut arc_t = [1.0f32; 3];
        let mut dot_t = Vec2::ZERO;
        let mut travel_t = 0.0;
        let mut arc_feel = ARC_FEEL;
        match pose {
            Pose::Hearing => {
                arc_feel = VOICE_FEEL;
                for (i, a) in arc_t.iter_mut().enumerate() {
                    let v = lvl(i * 3).powf(0.75);
                    *a = 0.82 + 0.9 * v * (1.0 - i as f32 * 0.12);
                }
                dot_t.y = -14.0 * lvl(8);
            }
            Pose::Thinking => travel_t = 0.7,
            Pose::Working => travel_t = 1.0,
            Pose::Asking => {
                arc_t = [0.78; 3];
                let sway = if reduced { 0.0 } else { ((now - self.pose_since) as f32 * 2.6).sin() * 5.0 };
                dot_t = Vec2::new(sway, -40.0);
            }
            Pose::Paused => {
                arc_t = [0.0; 3];
                dot_t.y = 2.0;
            }
            Pose::Failed => {
                arc_t = [0.55, 0.55, 0.55];
            }
            Pose::Idle | Pose::Done => {}
        }
        if let Some(l) = look {
            if !matches!(pose, Pose::Paused | Pose::Asking) {
                dot_t += Vec2::new(l.x.clamp(-1.0, 1.0) * 7.0, l.y.clamp(-1.0, 1.0) * 5.0);
            }
        }
        // Idle gestures: a hop or a settle every 5–10 s, only while resting. In any other pose
        // the clock keeps moving forward, so nothing is ever overdue (and no frame is wasted).
        let gestures = matches!(pose, Pose::Idle | Pose::Done) && !reduced;
        if !gestures {
            self.next_gesture = self.next_gesture.max(now + 3.0);
        }
        let mut due = if gestures { self.next_gesture } else { f64::INFINITY };
        if gestures && now >= self.next_gesture {
            if self.rand() < 0.6 {
                self.dot[1].kick(-170.0);
            } else {
                for (i, a) in self.arcs.iter_mut().enumerate() {
                    a.kick(2.2 - i as f32 * 0.4);
                }
            }
            self.next_gesture = now + 5.0 + 5.0 * self.rand() as f64;
            due = self.next_gesture;
        }
        // Travelling wave.
        self.travel.target = travel_t;
        self.travel.step(dt, Feel::SMOOTH);
        if self.travel.value > 0.001 {
            self.phase += dt * if pose == Pose::Working { 7.5 } else { 5.0 };
        }
        for (i, a) in self.arcs.iter_mut().enumerate() {
            a.target = arc_t[i];
            a.step(dt, arc_feel);
        }
        self.dot[0].target = dot_t.x;
        self.dot[1].target = dot_t.y;
        for d in &mut self.dot {
            d.step(dt, Feel::ELASTIC);
        }
        self.drop.step(dt, Feel::ELASTIC);
        self.shake.step(dt, Feel { stiffness: 520.0, damping: 9.0 });
        let moving = self.arcs.iter().any(|a| !a.settled())
            || self.dot.iter().any(|d| !d.settled())
            || !self.drop.settled()
            || !self.shake.settled()
            || !self.travel.settled()
            || self.travel.value > 0.001
            || matches!(pose, Pose::Hearing | Pose::Asking);
        (moving, due)
    }

    fn enter(&mut self, pose: Pose, now: f64, reduced: bool) {
        let from = self.pose;
        self.pose = pose;
        self.pose_since = now;
        if reduced {
            return;
        }
        match pose {
            Pose::Done => {
                // The jump: drop on the cord and bounce back, rebounds swell.
                self.drop.kick(520.0);
                for (i, a) in self.arcs.iter_mut().enumerate() {
                    a.kick(3.5 + i as f32);
                }
            }
            Pose::Failed => self.shake.kick(-900.0),
            Pose::Hearing if from != Pose::Hearing => self.dot[1].kick(-120.0),
            Pose::Idle if from == Pose::Paused => {
                for a in &mut self.arcs {
                    a.kick(6.0);
                }
            }
            _ => {}
        }
        self.next_gesture = now + 6.0;
    }

    /// Paint the mark fitted (centred) in `rect`. `weight` scales the stroke (1 = the logo's).
    pub fn paint(&self, p: &egui::Painter, rect: Rect, color: Color32, weight: f32) {
        let s = (rect.width() / BOX.width()).min(rect.height() / BOX.height());
        let origin = rect.center() - BOX.center().to_vec2() * s;
        let off = Vec2::new(self.shake.value, self.drop.value);
        let at = |x: f32, y: f32| origin + (Vec2::new(x, y) + off) * s;
        let stroke_w = STROKE * weight * s;

        let travel = self.travel.value;
        let mut pts: Vec<Pos2> = Vec::with_capacity(64);
        // The drop line: its top end sways a little with the travelling wave.
        let top_sway = travel * (self.phase + 1.2).sin() * 6.0;
        pts.push(at(LINE_X + top_sway * 0.3, TOP));
        pts.push(at(LINE_X, BASE - 12.0));
        // The rebounds.
        let seg = if rect.height() < 30.0 { 8 } else { 16 };
        for (i, (cx, r, below)) in ARCS.iter().enumerate() {
            let wave = 1.0 + travel * 0.4 * (self.phase - i as f32 * 1.3).sin();
            let amp = (self.arcs[i].value * wave).max(-0.4);
            let n = ((seg as f32) * (r / 40.0).sqrt()).ceil() as usize;
            for k in 0..=n {
                let th = std::f32::consts::PI * (1.0 - k as f32 / n as f32);
                let x = cx + r * th.cos();
                let dy = r * amp * th.sin();
                if i == 0 && k == 0 {
                    pts.push(at(x, BASE));
                    continue;
                }
                pts.push(at(x, if *below { BASE + dy } else { BASE - dy }));
            }
        }
        // Round cap at the top of the cord; the dot covers the far end.
        p.circle_filled(pts[0], stroke_w / 2.0, color);
        p.add(egui::Shape::line(pts, Stroke::new(stroke_w, color)));
        let dot = at(DOT.x + self.dot[0].value, DOT.y + self.dot[1].value);
        p.circle_filled(dot, DOT_R * weight.max(1.0) * s, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run the character at 60 fps until it rests; returns (frames until still, next wake-up).
    fn rest(m: &mut Mascot, pose: Pose, t0: f64) -> (usize, f64, f64) {
        let mut now = t0;
        for f in 0..600 {
            now += 1.0 / 60.0;
            let (moving, due) = m.update(now, 1.0 / 60.0, pose, &[], None, false);
            if !moving {
                return (f, due, now);
            }
        }
        panic!("{pose:?} never came to rest");
    }

    #[test]
    fn resting_poses_never_ask_for_frames_now() {
        // Regression: in a resting pose other than Idle the next gesture stayed in the past,
        // so the app asked for a repaint immediately, forever (about 9 % of a core at idle).
        for pose in [Pose::Idle, Pose::Done, Pose::Failed, Pose::Paused] {
            let mut m = Mascot::new();
            let (_, due, now) = rest(&mut m, pose, 100.0);
            assert!(due > now, "{pose:?}: next wake-up {due} is not after {now}");
        }
    }

    #[test]
    fn live_poses_keep_moving() {
        for pose in [Pose::Hearing, Pose::Asking, Pose::Thinking, Pose::Working] {
            let mut m = Mascot::new();
            let mut moving = false;
            for f in 0..300 {
                moving = m.update(f as f64 / 60.0, 1.0 / 60.0, pose, &[0.5; 30], None, false).0;
            }
            assert!(moving, "{pose:?} should animate continuously");
        }
    }
}
