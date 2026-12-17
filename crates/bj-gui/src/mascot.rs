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

//! The mascot: the bungeejump mark (a drop line and three rebounds ending in a dot) as a little
//! character made of springs.
//!
//! * Entrance: a real bungee jump. A beat to let the window settle, a free fall (gravity, so it
//!   accelerates instead of being yanked), the cord catches it, one clear rebound, a small one,
//!   still. The rebounds stretch on the catch one after the other, and the jumper (the dot)
//!   follows through a moment later.
//! * The jumper (the dot) is tied to the cord: wherever it goes, the tail of the cord bends after
//!   it, so it hops, glances and raises its hand *on* the cord instead of floating off it.
//! * Idle: it rests. Every few seconds it does a small gesture from a little repertoire (a hop, a
//!   ripple down the cord, a glance around, a stretch), then goes still again, so an idle app
//!   costs nothing between gestures. With the pointer close by it perks up.
//! * Hearing you: the rebounds swell with your voice; each one reads a slightly older sample, so
//!   speech rolls down the cord like a real wave. The level is smoothed (fast attack, slower
//!   release) before it drives the springs, so it breathes with speech instead of jittering.
//! * Thinking / working: a wave travels along the cord and the jumper rides it (faster when
//!   working; the speed eases).
//! * Asking: the dot lifts up and hovers, like a raised hand.
//! * Done: it jumps: a little crouch up (anticipation), then the whole mark drops and bounces back
//!   on its cord, the rebounds swell in turn and the dot hops.
//! * Failed: it shakes its head (three swings) and droops.
//! * Paused: the cord goes slack with a slow exhale and the dot rests; resuming springs it back
//!   to life, rebound by rebound.
//! * The dot glances towards the mouse pointer (eased, no wobble); clicking pokes it (a dip and
//!   a hop).
//! * Reduced motion: everything goes straight to its pose, except the reaction to your voice.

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

// Feels (damping ratio in brackets). Everything rings out in about a second: the character is
// elastic, never wobbly.
/// The whole body on its cord (0.40, ~3.9 Hz).
const BODY_FEEL: Feel = Feel { stiffness: 600.0, damping: 19.6 };
/// The rebounds (0.41).
const ARC_FEEL: Feel = Feel { stiffness: 380.0, damping: 16.0 };
/// The rebounds following your voice (0.57: lively, but no ringing on every syllable).
const VOICE_FEEL: Feel = Feel { stiffness: 560.0, damping: 27.0 };
/// The jumper (0.38).
const DOT_FEEL: Feel = Feel { stiffness: 420.0, damping: 15.5 };
/// The glance towards the pointer (1.0: eased, no wobble).
const LOOK_FEEL: Feel = Feel { stiffness: 110.0, damping: 21.0 };
/// The cord going slack when paused (1.1: a slow exhale, no flip).
const SLACK_FEEL: Feel = Feel { stiffness: 110.0, damping: 23.0 };
/// Wave speed changes (thinking → working).
const SPEED_FEEL: Feel = Feel { stiffness: 40.0, damping: 12.6 };

/// At rest once motion is below this, in grid units (one unit is at most ~1.5 px on screen).
const POS_TOL: f32 = 0.04;
/// Same for the rebound amplitudes (a fraction of the radius: 0.0015 × 40 = 0.06 units).
const ARC_TOL: f32 = 0.0015;

/// The entrance: a beat (so a slow PC's first frames are not spent mid-air), then free fall from
/// `FALL_FROM` (out of sight above the field) under `FALL_G` until the cord catches at rest
/// height, 0.48 s later.
const FALL_DELAY: f32 = 0.14;
const FALL_FROM: f32 = -300.0;
const FALL_G: f32 = 2600.0;
/// When the cord catches, in seconds after [`Mascot::jump_in`] (the onboarding times its text
/// to it).
pub const CATCH_AT: f32 = 0.62;

/// A hop of the dot: up at `v` units/s under gravity `g`, back down onto the cord.
#[derive(Clone, Copy, Debug)]
struct Hop {
    t: f32,
    v: f32,
    g: f32,
}

impl Hop {
    const IDLE: (f32, f32) = (150.0, 940.0); // 12 units high, 0.32 s
    const POKE: (f32, f32) = (205.0, 1100.0); // 19 units, 0.37 s
    const DONE: (f32, f32) = (240.0, 1150.0); // 25 units, 0.42 s

    fn new((v, g): (f32, f32)) -> Hop {
        Hop { t: 0.0, v, g }
    }
    fn duration(&self) -> f32 {
        2.0 * self.v / self.g
    }
    /// Height offset (negative is up).
    fn y(&self) -> f32 {
        let t = self.t.min(self.duration());
        -self.v * t + 0.5 * self.g * t * t
    }
}

/// A held expression during an idle gesture: for `secs`, the dot leans by `dot` and the
/// rebounds scale by `arcs` (the springs ease in and out of it).
#[derive(Clone, Copy, Debug)]
struct Hold {
    secs: f32,
    dot: Vec2,
    arcs: f32,
}

/// A push that happens a little later (staggered motion: follow-through, ripples).
#[derive(Clone, Copy, Debug)]
enum Cue {
    Arc(usize, f32),
    Dot(f32),
    Body(f32),
    Hop((f32, f32)),
}

pub struct Mascot {
    arcs: [Spring; 3],
    drop: Spring,
    shake: Spring,
    dot: [Spring; 2],
    look: [Spring; 2],
    travel: Spring,
    speed: Spring,
    phase: f32,
    /// Smoothed voice level per rebound, and for the dot.
    env: [f32; 4],
    /// The entrance's own clock while it runs (negative: the beat before the fall).
    fall: Option<f32>,
    hop: Option<Hop>,
    /// Pending pushes: (seconds from now, what).
    cues: Vec<(f32, Cue)>,
    /// Held expressions, played in order (idle gestures: a glance around, a stretch).
    holds: Vec<Hold>,
    /// Animation time since the last entrance (frame times added up, like the fall itself).
    since_jump: f32,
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
            look: [Spring::new(0.0); 2],
            travel: Spring::new(0.0),
            speed: Spring::new(5.0),
            phase: 0.0,
            env: [0.0; 4],
            fall: None,
            hop: None,
            cues: Vec::new(),
            holds: Vec::new(),
            since_jump: 0.0,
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

    /// The bungee entrance: a beat, a free fall from above, caught by the cord.
    pub fn jump_in(&mut self) {
        self.drop = Spring { value: FALL_FROM, velocity: 0.0, target: 0.0 };
        self.fall = Some(-FALL_DELAY);
        self.since_jump = 0.0;
        self.hop = None;
        self.cues.clear();
        self.holds.clear();
        for a in &mut self.arcs {
            // Tucked in on the way down; they stretch out when the cord catches.
            *a = Spring { value: 0.72, velocity: 0.0, target: 1.0 };
        }
        self.dot = [Spring::new(0.0); 2];
    }

    /// Seconds of animation since the entrance began. Text that should follow the catch is timed
    /// on this clock, so it stays in step with the character even when a slow PC drops frames.
    pub fn since_jump(&self) -> f32 {
        self.since_jump
    }

    /// A click on the character: a dip, a ripple down the cord and a hop.
    pub fn poke(&mut self) {
        self.drop.kick(300.0);
        for i in 0..3 {
            self.cues.push((0.03 + i as f32 * 0.05, Cue::Arc(i, 3.2 - i as f32 * 0.5)));
        }
        if self.hop.is_none() {
            self.cues.push((0.06, Cue::Hop(Hop::POKE)));
        } else {
            self.dot[1].kick(-120.0);
        }
    }

    /// Step the springs. `level` is the voice level history (0..1, oldest first), `look` the
    /// pointer direction from the mascot (-1..1 each axis) when the pointer is near. Returns
    /// whether it still moves (and when its next idle gesture is due, as app time in seconds).
    pub fn update(&mut self, now: f64, dt: f32, pose: Pose, levels: &[f32], look: Option<Vec2>, reduced: bool) -> (bool, f64) {
        if pose != self.pose {
            self.enter(pose, now, reduced);
        }
        self.since_jump = (self.since_jump + dt).min(3600.0);
        // Targets.
        let lvl = |back: usize| levels.len().checked_sub(1 + back).and_then(|i| levels.get(i)).copied().unwrap_or(0.0);
        let mut arc_t = [1.0f32; 3];
        let mut dot_t = Vec2::ZERO;
        let mut travel_t = 0.0;
        let mut arc_feel = ARC_FEEL;
        match pose {
            Pose::Hearing => {
                arc_feel = VOICE_FEEL;
                // Envelope follower: rises within ~25 ms, falls over ~110 ms.
                let follow = |env: &mut f32, raw: f32| {
                    let tau = if raw > *env { 0.025 } else { 0.11 };
                    *env += (raw - *env) * (1.0 - (-dt / tau).exp());
                };
                for i in 0..3 {
                    follow(&mut self.env[i], lvl(i * 3).powf(0.75));
                    arc_t[i] = 0.82 + 0.9 * self.env[i] * (1.0 - i as f32 * 0.12);
                }
                follow(&mut self.env[3], lvl(8));
                dot_t.y = -14.0 * self.env[3];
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
                arc_feel = SLACK_FEEL;
                dot_t.y = 2.0;
            }
            Pose::Failed => {
                arc_t = [0.55, 0.55, 0.55];
                dot_t.y = 5.0;
            }
            Pose::Idle | Pose::Done => {}
        }
        if pose != Pose::Hearing {
            self.env = [0.0; 4];
        }
        if self.fall.is_some() && !reduced {
            // Tucked in while falling.
            arc_t = [0.72; 3];
        }
        let look_t = match look {
            Some(l) if !matches!(pose, Pose::Paused | Pose::Asking) => Vec2::new(l.x.clamp(-1.0, 1.0) * 7.0, l.y.clamp(-1.0, 1.0) * 5.0),
            _ => Vec2::ZERO,
        };
        if matches!(pose, Pose::Idle | Pose::Done) {
            // The pointer close by: it perks up (rebounds a touch taller, the jumper lifts),
            // like noticing you.
            if look.is_some_and(|l| l.length() < 0.4) {
                arc_t = arc_t.map(|a| a * 1.07);
                dot_t.y -= 5.0;
            }
            if let Some(h) = self.holds.first() {
                arc_t = arc_t.map(|a| a * h.arcs);
                dot_t += h.dot;
            }
        } else {
            self.holds.clear();
        }
        // Idle gestures: a hop or a ripple every 5–10 s, only while resting. In any other pose
        // the clock keeps moving forward, so nothing is ever overdue (and no frame is wasted).
        let gestures = matches!(pose, Pose::Idle | Pose::Done) && !reduced && self.fall.is_none();
        if !gestures {
            self.next_gesture = self.next_gesture.max(now + 3.0);
        }
        let mut due = if gestures { self.next_gesture } else { f64::INFINITY };
        if gestures && now >= self.next_gesture {
            // A small repertoire, so it never feels like a loop.
            let pick = self.rand();
            if pick < 0.34 && self.hop.is_none() {
                self.hop = Some(Hop::new(Hop::IDLE));
            } else if pick < 0.58 {
                // A ripple runs down the cord to the jumper.
                for i in 0..3 {
                    self.cues.push((i as f32 * 0.06, Cue::Arc(i, 1.9 - i as f32 * 0.25)));
                }
            } else if pick < 0.8 {
                // A glance around: one way, a beat, the other way, back.
                let side = if self.rand() < 0.5 { -1.0 } else { 1.0 };
                self.holds = vec![
                    Hold { secs: 0.55, dot: Vec2::new(6.0 * side, -3.0), arcs: 1.0 },
                    Hold { secs: 0.6, dot: Vec2::new(-6.0 * side, -3.0), arcs: 1.0 },
                ];
            } else {
                // A stretch: the cord draws itself up tall, the jumper reaches, then relaxes.
                self.holds = vec![Hold { secs: 0.7, dot: Vec2::new(0.0, -8.0), arcs: 1.16 }];
            }
            self.next_gesture = now + 5.0 + 5.0 * self.rand() as f64;
            due = self.next_gesture;
        }

        // Reduced motion: straight to the pose (the voice still moves the rebounds).
        if reduced {
            self.fall = None;
            self.hop = None;
            self.cues.clear();
            self.holds.clear();
            self.drop = Spring::new(0.0);
            self.shake = Spring::new(0.0);
            self.dot = [Spring::new(dot_t.x), Spring::new(dot_t.y)];
            self.look = [Spring::new(look_t.x), Spring::new(look_t.y)];
            self.travel = Spring::new(0.0);
            for (i, a) in self.arcs.iter_mut().enumerate() {
                a.target = arc_t[i];
                if pose == Pose::Hearing {
                    a.step_within(dt, arc_feel, ARC_TOL);
                } else {
                    *a = Spring::new(arc_t[i]);
                }
            }
            let moving = pose == Pose::Hearing || self.arcs.iter().any(|a| !a.settled_within(ARC_TOL));
            return (moving, due);
        }

        self.run_cues(dt);
        if let Some(h) = self.holds.first_mut() {
            h.secs -= dt;
            if h.secs <= 0.0 {
                self.holds.remove(0);
            }
        }
        let falling = self.fall.is_some();
        self.step_fall(dt);
        if let Some(h) = &mut self.hop {
            h.t += dt;
            if h.t >= h.duration() {
                // Landing: the dot sinks into the cord a touch and the last rebound twitches.
                self.hop = None;
                self.dot[1].kick(70.0);
                self.arcs[2].kick(0.9);
            }
        }
        // Travelling wave.
        self.travel.target = travel_t;
        self.travel.step_within(dt, Feel::SMOOTH, 0.002);
        self.speed.target = if pose == Pose::Working { 7.5 } else { 5.0 };
        self.speed.step_within(dt, SPEED_FEEL, 0.01);
        if self.travel.value > 0.001 {
            self.phase = (self.phase + dt * self.speed.value) % (std::f32::consts::TAU * 64.0);
        }
        for (i, a) in self.arcs.iter_mut().enumerate() {
            a.target = arc_t[i];
            a.step_within(dt, arc_feel, ARC_TOL);
        }
        for (i, l) in self.look.iter_mut().enumerate() {
            l.target = if i == 0 { look_t.x } else { look_t.y };
            l.step_within(dt, LOOK_FEEL, POS_TOL);
        }
        self.dot[0].target = dot_t.x;
        self.dot[1].target = dot_t.y;
        for d in &mut self.dot {
            d.step_within(dt, DOT_FEEL, POS_TOL);
        }
        if !falling {
            self.drop.step_within(dt, BODY_FEEL, POS_TOL);
        }
        self.shake.step_within(dt, Feel::SHAKE, POS_TOL);
        let moving = self.arcs.iter().any(|a| !a.settled_within(ARC_TOL))
            || self.dot.iter().chain(&self.look).any(|d| !d.settled_within(POS_TOL))
            || !self.drop.settled_within(POS_TOL)
            || !self.shake.settled_within(POS_TOL)
            || !self.travel.settled_within(0.002)
            || self.travel.value > 0.001
            || self.fall.is_some()
            || self.hop.is_some()
            || !self.cues.is_empty()
            || !self.holds.is_empty()
            || matches!(pose, Pose::Hearing | Pose::Asking);
        (moving, due)
    }

    /// Fire the pushes that are due.
    fn run_cues(&mut self, dt: f32) {
        let mut i = 0;
        while i < self.cues.len() {
            self.cues[i].0 -= dt;
            if self.cues[i].0 > 0.0 {
                i += 1;
                continue;
            }
            match self.cues.swap_remove(i).1 {
                Cue::Arc(k, v) => self.arcs[k].kick(v),
                Cue::Dot(v) => self.dot[1].kick(v),
                Cue::Body(v) => self.drop.kick(v),
                Cue::Hop(h) => {
                    if self.hop.is_none() {
                        self.hop = Some(Hop::new(h));
                    }
                }
            }
        }
    }

    /// The entrance's free fall, exact for any frame time; hands over to the cord spring (with
    /// the fall's speed) the moment it reaches rest height.
    fn step_fall(&mut self, dt: f32) {
        let Some(t) = self.fall else { return };
        let t = t + dt;
        if t <= 0.0 {
            self.fall = Some(t);
            return;
        }
        let catch = (2.0 * -FALL_FROM / FALL_G).sqrt();
        if t < catch {
            self.fall = Some(t);
            self.drop.value = FALL_FROM + 0.5 * FALL_G * t * t;
            self.drop.velocity = FALL_G * t;
            return;
        }
        // Caught: the cord takes over with the fall's speed, for the rest of this frame.
        self.fall = None;
        self.drop = Spring { value: 0.0, velocity: FALL_G * catch, target: 0.0 };
        let late = t - catch;
        self.drop.step_within(late, BODY_FEEL, POS_TOL);
        for i in 0..3 {
            self.cues.push((i as f32 * 0.045 - late, Cue::Arc(i, 4.2 - i as f32 * 0.5)));
        }
        // The jumper follows through a beat later.
        self.cues.push((0.07 - late, Cue::Dot(170.0)));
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
                // Anticipation (a small crouch up), then the jump: drop on the cord and bounce
                // back, the rebounds swell in turn, the dot hops.
                self.drop.kick(-210.0);
                self.cues.push((0.11, Cue::Body(640.0)));
                for i in 0..3 {
                    self.cues.push((0.12 + i as f32 * 0.05, Cue::Arc(i, 3.4 + i as f32 * 0.4)));
                }
                self.cues.push((0.16, Cue::Hop(Hop::DONE)));
            }
            Pose::Failed => self.shake.kick(-620.0),
            Pose::Hearing if from != Pose::Hearing => self.dot[1].kick(-120.0),
            Pose::Idle if from == Pose::Paused => {
                // Back to life, rebound by rebound.
                for i in 0..3 {
                    self.cues.push((i as f32 * 0.06, Cue::Arc(i, 5.5 - i as f32 * 0.6)));
                }
                self.cues.push((0.16, Cue::Hop(Hop::IDLE)));
            }
            _ => {}
        }
        self.next_gesture = now + 6.0;
    }

    /// The mark at rest, for brand marks (the title-bar tile): the character moves, the logo
    /// beside the name does not.
    pub fn paint_still(p: &egui::Painter, rect: Rect, color: Color32, weight: f32) {
        Mascot::new().paint(p, rect, color, weight);
    }

    /// Paint the mark fitted (centred) in `rect`. `weight` scales the stroke (1 = the logo's).
    pub fn paint(&self, p: &egui::Painter, rect: Rect, color: Color32, weight: f32) {
        let s = (rect.width() / BOX.width()).min(rect.height() / BOX.height());
        let origin = rect.center() - BOX.center().to_vec2() * s;
        let at = |q: Pos2| origin + q.to_vec2() * s;
        let stroke_w = STROKE * weight * s;
        let (cord, dot) = self.shape(if rect.height() < 30.0 { 8 } else { 16 });
        let pts: Vec<Pos2> = cord.into_iter().map(at).collect();
        // Round cap at the top of the cord; the dot covers the far end.
        p.circle_filled(pts[0], stroke_w / 2.0, color);
        p.add(egui::Shape::line(pts, Stroke::new(stroke_w, color)));
        p.circle_filled(at(dot), DOT_R * weight.max(1.0) * s, color);
    }

    /// Where the jumper is, relative to its place on the mark (grid units).
    fn dot_offset(&self) -> Vec2 {
        let hop = self.hop.map_or(0.0, |h| h.y());
        // While thinking or working, the jumper rides the wave as if it were the next rebound.
        let ride = self.travel.value * 5.0 * (self.phase - 3.0 * 1.3).sin();
        Vec2::new(self.dot[0].value + self.look[0].value, self.dot[1].value + self.look[1].value + hop + ride)
    }

    /// The cord as a polyline and the dot's centre, in grid units (whole-body motion included).
    /// The jumper is tied to the cord: wherever the dot goes (a hop, a glance, a raised hand),
    /// the tail of the cord bends after it, more towards the end, so the two never come apart.
    fn shape(&self, seg: usize) -> (Vec<Pos2>, Pos2) {
        let off = Vec2::new(self.shake.value, self.drop.value);
        let tug = self.dot_offset();
        let travel = self.travel.value;
        let mut pts: Vec<Pos2> = Vec::with_capacity(64);
        // The drop line: its top end sways a little with the travelling wave.
        let top_sway = travel * (self.phase + 1.2).sin() * 6.0;
        pts.push(Pos2::new(LINE_X + top_sway * 0.3, TOP) + off);
        pts.push(Pos2::new(LINE_X, BASE - 12.0) + off);
        // The rebounds. The tether runs over the last two (by length), easing in from zero so
        // the bend starts tangentially (no kink) and reaching the dot exactly at the end.
        let (l1, l2) = (ARCS[1].1, ARCS[2].1);
        for (i, (cx, r, below)) in ARCS.iter().enumerate() {
            let wave = 1.0 + travel * 0.4 * (self.phase - i as f32 * 1.3).sin();
            let amp = (self.arcs[i].value * wave).max(-0.4);
            let n = ((seg as f32) * (r / 40.0).sqrt()).ceil() as usize;
            for k in 0..=n {
                let u = k as f32 / n as f32;
                let th = std::f32::consts::PI * (1.0 - u);
                let x = cx + r * th.cos();
                let dy = r * amp * th.sin();
                let y = if i == 0 && k == 0 { BASE } else if *below { BASE + dy } else { BASE - dy };
                let along = match i {
                    1 => u * l1 / (l1 + l2),
                    2 => (l1 + u * l2) / (l1 + l2),
                    _ => 0.0,
                };
                pts.push(Pos2::new(x, y) + off + tug * along.powf(2.2));
            }
        }
        (pts, DOT + off + tug)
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

    /// The entrance at a fixed frame rate: drop offsets every 1/30 s of animation time (a frame
    /// boundary at 30, 60 and 120 Hz alike).
    fn entrance(hz: usize) -> Vec<f32> {
        let mut m = Mascot::new();
        m.jump_in();
        let per = hz / 30;
        let mut out = vec![];
        for f in 0..hz * 2 {
            m.update(10.0 + f as f64 / hz as f64, 1.0 / hz as f32, Pose::Idle, &[], None, false);
            if (f + 1) % per == 0 {
                out.push(m.drop.value);
            }
        }
        out
    }

    #[test]
    fn catch_at_matches_the_fall() {
        let catch = FALL_DELAY + (2.0 * -FALL_FROM / FALL_G).sqrt();
        assert!((catch - CATCH_AT).abs() < 0.01, "catch at {catch}");
    }

    #[test]
    fn entrance_falls_catches_and_rests_within_a_second_and_a_half() {
        let mut m = Mascot::new();
        m.jump_in();
        let (frames, _, _) = rest(&mut m, Pose::Idle, 10.0);
        let secs = frames as f32 / 60.0;
        assert!(secs < 1.5, "entrance took {secs} s");
        assert_eq!(m.drop.value, 0.0);
        assert!(m.arcs.iter().all(|a| a.value == 1.0));
    }

    #[test]
    fn entrance_is_a_fall_then_one_clear_rebound() {
        let d = entrance(60);
        // The beat: still up there (samples are 1/30 s apart).
        assert_eq!(d[2], FALL_FROM);
        // Gravity: it speeds up on the way down (each 100 ms covers more ground).
        let (a, b, c) = (d[8] - d[5], d[11] - d[8], d[14] - d[11]);
        assert!(a < b && b < c, "{a} {b} {c}");
        // The cord stretches below rest, but keeps the mark on screen, then rebounds less.
        let below = d.iter().cloned().fold(0.0f32, f32::max);
        assert!(below > 15.0 && below < 45.0, "catch stretch {below}");
        let catch = d.iter().position(|v| *v >= 0.0).unwrap();
        let after_peak = d[catch..].iter().position(|v| *v == below).unwrap() + catch;
        let rebound = d[after_peak..].iter().cloned().fold(0.0f32, f32::min);
        assert!(-rebound < below * 0.4, "rebound {rebound} vs stretch {below}");
    }

    #[test]
    fn entrance_is_the_same_at_any_frame_rate() {
        let (a, b, c) = (entrance(30), entrance(60), entrance(120));
        for i in 0..a.len() {
            assert!((a[i] - b[i]).abs() < 1.0 && (b[i] - c[i]).abs() < 1.0, "frame {i}: {} {} {}", a[i], b[i], c[i]);
        }
        assert!(a.last().unwrap().abs() < 0.05 && c.last().unwrap().abs() < 0.05);
    }

    #[test]
    fn done_and_failed_read_as_one_gesture() {
        for (pose, max) in [(Pose::Done, 1.6), (Pose::Failed, 1.1)] {
            let mut m = Mascot::new();
            m.update(10.0, 1.0 / 60.0, Pose::Idle, &[], None, false);
            let (frames, _, _) = rest(&mut m, pose, 10.0);
            let secs = frames as f32 / 60.0;
            assert!(secs < max, "{pose:?} moved for {secs} s");
        }
    }

    #[test]
    fn reduced_motion_goes_straight_to_the_pose() {
        let mut m = Mascot::new();
        m.jump_in();
        m.poke();
        let (moving, _) = m.update(10.0, 1.0 / 60.0, Pose::Paused, &[], None, true);
        assert!(!moving);
        assert_eq!(m.drop.value, 0.0);
        assert!(m.arcs.iter().all(|a| a.value == 0.0));
        // ...but it still reacts to your voice.
        let (moving, _) = m.update(10.1, 1.0 / 60.0, Pose::Hearing, &[0.8; 30], None, true);
        assert!(moving);
    }

    #[test]
    fn voice_drives_the_cord_smoothly() {
        // Choppy input (a level that jumps every frame) must not make the cord jitter.
        let mut m = Mascot::new();
        let mut lo = f32::MAX;
        let mut hi = f32::MIN;
        for f in 0..180 {
            let l = if f % 2 == 0 { 0.25 } else { 0.85 };
            m.update(10.0 + f as f64 / 60.0, 1.0 / 60.0, Pose::Hearing, &[l; 30], None, false);
            if f >= 120 {
                lo = lo.min(m.arcs[0].value);
                hi = hi.max(m.arcs[0].value);
            }
        }
        assert!(hi - lo < 0.12, "cord jitters by {}", hi - lo);
        // ...and still clearly swells with the voice.
        assert!(lo > 1.2, "cord at {lo} for a loud voice");
    }

    /// The far end of the cord, and the dot.
    fn tail(m: &Mascot) -> (Pos2, Pos2) {
        let (cord, dot) = m.shape(16);
        (*cord.last().unwrap(), dot)
    }

    #[test]
    fn the_jumper_never_comes_off_the_cord() {
        let mut m = Mascot::new();
        let (end, dot) = tail(&m);
        assert!((end - dot).length() < 0.01, "at rest");
        // Mid-hop, glancing at the pointer, with a raised hand, riding the thinking wave.
        m.hop = Some(Hop { t: 0.15, ..Hop::new(Hop::POKE) });
        let (end, dot) = tail(&m);
        assert!((end - dot).length() < 0.01 && dot.y < DOT.y - 10.0, "mid-hop {end:?} {dot:?}");
        for (f, pose) in [Pose::Asking, Pose::Thinking].into_iter().flat_map(|p| (0..90).map(move |f| (f, p))) {
            m.update(20.0 + f as f64 / 60.0, 1.0 / 60.0, pose, &[], Some(Vec2::new(0.8, -0.5)), false);
            let (end, dot) = tail(&m);
            assert!((end - dot).length() < 0.01, "{pose:?} frame {f}: {end:?} {dot:?}");
        }
    }

    #[test]
    fn the_tether_bends_the_tail_not_the_body() {
        let mut m = Mascot::new();
        let still = m.shape(16).0;
        m.hop = Some(Hop { t: 0.15, ..Hop::new(Hop::POKE) });
        let bent = m.shape(16).0;
        // The drop line and the first rebound stay put; the last points move the most.
        let n0 = 2 + ((16.0f32).ceil() as usize + 1);
        assert!(still[..n0].iter().zip(&bent[..n0]).all(|(a, b)| (*a - *b).length() < 1e-4));
        let moved: Vec<f32> = still.iter().zip(&bent).map(|(a, b)| (*a - *b).length()).collect();
        assert!(moved.windows(2).skip(n0).all(|w| w[1] >= w[0] - 1e-4), "{moved:?}");
    }

    #[test]
    fn idle_gestures_all_come_to_rest() {
        // Every gesture in the repertoire ends, and the next one is scheduled in the future.
        let mut m = Mascot::new();
        let mut now = 100.0;
        for _ in 0..12 {
            m.next_gesture = now;
            let (_, due, t) = rest(&mut m, Pose::Idle, now);
            assert!(due > t);
            now = t + 1.0;
        }
    }
}

