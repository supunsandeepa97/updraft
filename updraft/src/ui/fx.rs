//! Futuristic motion (21 Dec 2026): the orb's birth on summon, the listening
//! orbit and holo ripples, the collapse on dismiss, the hand-off trail from
//! the orb to the task pill and the glass sheen on appear.
//!
//! Pure and testable: the overlay keeps one [`Fx`] (start times only, fixed
//! arrays, no allocation per frame) and asks it for a frame of each effect;
//! `render` draws those frames. `calm` (config `ui_effects = "calm"`, or
//! Windows' "Animation effects" off) turns every effect into a short fade,
//! and [`Fx::active`] says when the 16 ms timer may stop.

use std::f64::consts::{PI, TAU};
use std::sync::OnceLock;

use super::anim::{ease_in, ease_out, ease_std, noise, progress, spring};

// ------------------------------------------------------------------ timings

/// Every duration of the futuristic effects (seconds). Each phase stays in
/// the 100-400 ms band; the totals are separate.
pub struct Timing;

impl Timing {
    /// The birth, start to settled.
    pub const BIRTH: f64 = 0.90;
    /// The neon ring expands from the orb point and fades.
    pub const RING: f64 = 0.40;
    /// One particle's flight into the orb.
    pub const PARTICLE: f64 = 0.40;
    /// The last particle starts this late.
    pub const PARTICLE_STAGGER: f64 = 0.16;
    /// The body grows in (spring) from here, over `BODY`.
    pub const BODY_AT: f64 = 0.20;
    pub const BODY: f64 = 0.36;
    /// The scan line sweeps the body.
    pub const SCAN_AT: f64 = 0.42;
    pub const SCAN: f64 = 0.26;
    /// The final glow pulse.
    pub const PULSE_AT: f64 = 0.68;
    pub const PULSE: f64 = 0.22;
    /// Dismiss: the body collapses to a point, then the afterglow.
    pub const COLLAPSE: f64 = 0.22;
    pub const AFTERGLOW: f64 = 0.20;
    pub const DISMISS: f64 = Self::COLLAPSE + Self::AFTERGLOW;
    /// Hand-off: the streak leaves the orb, then runs round the pill.
    pub const STREAK_DROP: f64 = 0.10;
    pub const STREAK_RUN: f64 = 0.35;
    pub const STREAK: f64 = Self::STREAK_DROP + Self::STREAK_RUN;
    /// Then the pill's edge glows briefly.
    pub const EDGE_GLOW: f64 = 0.30;
    pub const HANDOFF: f64 = Self::STREAK + Self::EDGE_GLOW;
    /// Calm: the hand-off is only the edge glow, faded in and out.
    pub const CALM_GLOW: f64 = 0.30;
    /// Listening: one revolution of the orbiting arc.
    pub const ORBIT: f64 = 2.4;
    /// One holo ripple, and the least time between two.
    pub const RIPPLE: f64 = 0.70;
    pub const RIPPLE_GAP: f64 = 0.28;
    /// The glass sheen on appear (pill, toasts).
    pub const SHEEN: f64 = 0.60;

    /// The phases (each 100-400 ms).
    #[cfg(test)]
    pub const PHASES: [f64; 10] = [
        Self::RING,
        Self::PARTICLE,
        Self::BODY,
        Self::SCAN,
        Self::PULSE,
        Self::COLLAPSE,
        Self::AFTERGLOW,
        Self::STREAK_RUN,
        Self::EDGE_GLOW,
        Self::CALM_GLOW,
    ];
}

// ------------------------------------------------------------------ the particles

/// How many particles converge into the orb.
pub const PARTICLES: usize = 16;

/// One particle's path, fixed at start: where it comes from (angle and
/// distance in DIP from the orb centre), how it curls in, when it starts,
/// its size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Particle {
    pub angle: f64,
    pub dist: f64,
    pub curl: f64,
    pub delay: f64,
    pub size: f64,
}

/// The particle table, computed once (seeded noise, so it never changes).
/// They come from the sides and below: the orb sits 40 DIP under the top
/// of the screen, so nothing starts above it.
pub fn particles() -> &'static [Particle; PARTICLES] {
    static P: OnceLock<[Particle; PARTICLES]> = OnceLock::new();
    P.get_or_init(|| {
        std::array::from_fn(|i| {
            let k = i as u32;
            // Spread over -17..197 degrees (0 = right, 90 = down), evenly with jitter.
            let base = -0.30 + (PI + 0.60) * (i as f64 + 0.5) / PARTICLES as f64;
            Particle {
                angle: base + 0.06 * noise(31, k),
                dist: 38.0 + 10.0 * (0.5 + 0.5 * noise(37, k)),
                curl: 0.55 * noise(41, k),
                delay: Timing::PARTICLE_STAGGER * (0.5 + 0.5 * noise(43, k)),
                size: 1.15 + 0.55 * (0.5 + 0.5 * noise(47, k)),
            }
        })
    })
}

/// Where particle `p` is `t` s into the birth: (dx, dy) from the orb centre,
/// its radius and alpha; None before it starts or after it arrived.
pub fn particle_at(p: &Particle, t: f64) -> Option<(f64, f64, f64, f64)> {
    let u = t - p.delay;
    if !(0.0..Timing::PARTICLE).contains(&u) && !(t < p.delay && t >= 0.0) {
        return None;
    }
    // Before its start it waits, faint, at its start point (frame 0 shows the field).
    let u = u.max(0.0);
    let e = spring(u, 0.52, 0.86).min(1.04);
    let r = p.dist * (1.0 - e) + 4.0 * e;
    let a = p.angle + p.curl * e;
    let wait = if t < p.delay { 0.45 } else { 1.0 };
    let arrive = (1.0 - progress(u - 0.26, Timing::PARTICLE - 0.26)).powf(1.5);
    let alpha = wait * (0.45 + 0.55 * progress(u, 0.08)) * arrive;
    Some((r * a.cos(), r * a.sin(), p.size * (1.0 - 0.35 * e), alpha))
}

// ------------------------------------------------------------------ frames

/// One frame of the birth (all relative to the orb centre; DIP and 0..1).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Birth {
    /// Seconds since the summon.
    pub t: f64,
    /// The bright seed point at the start (alpha).
    pub spark: f64,
    /// The neon ring: radius (DIP) and alpha.
    pub ring: (f64, f64),
    /// The body's scale (0..~1.04) and opacity.
    pub body: f64,
    pub body_a: f64,
    /// The scan line: its position over the body (0 top .. 1 bottom), None outside its phase.
    pub scan: Option<f64>,
    /// The glow pulse (0..1..0) and its ring's growth (0..1).
    pub pulse: f64,
    pub pulse_k: f64,
}

/// The birth `t` s after the summon; None once it has settled.
pub fn birth(t: f64) -> Option<Birth> {
    if !(0.0..Timing::BIRTH).contains(&t) {
        return None;
    }
    let rk = progress(t, Timing::RING);
    let ring = if rk < 1.0 { (2.0 + 42.0 * ease_out(rk), 0.9 * (1.0 - ease_in(rk))) } else { (0.0, 0.0) };
    let spark = 1.0 - ease_in(progress(t, 0.18));
    let bt = t - Timing::BODY_AT;
    let body = if bt > 0.0 { spring(bt, Timing::BODY * 1.25, 0.78).clamp(0.0, 1.04) } else { 0.0 };
    let body_a = progress(bt, 0.16);
    let sk = (t - Timing::SCAN_AT) / Timing::SCAN;
    let scan = (0.0..1.0).contains(&sk).then(|| ease_std(sk));
    let pk = (t - Timing::PULSE_AT) / Timing::PULSE;
    let (pulse, pulse_k) = if (0.0..1.0).contains(&pk) { ((PI * pk).sin(), ease_out(pk)) } else { (0.0, 0.0) };
    Some(Birth {
        t,
        spark,
        ring,
        body,
        body_a,
        scan,
        pulse,
        pulse_k,
    })
}

/// One frame of the dismiss: the body's scale and the afterglow point.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Dismiss {
    /// The body's scale (1 -> 0) and opacity.
    pub body: f64,
    pub body_a: f64,
    /// The flare: a thin horizontal line (half width, DIP) as it closes.
    pub flare: f64,
    /// The afterglow point's alpha.
    pub glow: f64,
}

pub fn dismiss(t: f64) -> Option<Dismiss> {
    if !(0.0..Timing::DISMISS).contains(&t) {
        return None;
    }
    let ck = progress(t, Timing::COLLAPSE);
    let gk = progress(t - Timing::COLLAPSE, Timing::AFTERGLOW);
    let e = ease_in(ck);
    Some(Dismiss {
        body: 1.0 - e,
        body_a: 1.0 - 0.4 * e,
        // The flare opens as the body closes, then shrinks to the point.
        flare: 16.0 * e * (1.0 - ease_out(gk)),
        glow: if ck < 1.0 { 0.6 * e } else { 0.6 + 0.4 * (1.0 - gk) * (1.0 - gk) - 0.6 * ease_in(gk) }.clamp(0.0, 1.0),
    })
}

/// One frame of the hand-off: the streak's head (0..1 down from the orb,
/// then 0..1 round the pill) and the edge glow.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Handoff {
    /// The drop from the orb to the pill's top (0..1), None once it reached the pill.
    pub drop: Option<f64>,
    /// How far the two heads have run round the pill (0..1 of half its outline).
    pub run: Option<f64>,
    /// The streak's opacity (fades as it closes on the bottom).
    pub streak_a: f64,
    /// The pill's edge glow (0..1).
    pub glow: f64,
}

pub fn handoff(t: f64, calm: bool) -> Option<Handoff> {
    if calm {
        if !(0.0..Timing::CALM_GLOW).contains(&t) {
            return None;
        }
        let k = t / Timing::CALM_GLOW;
        return Some(Handoff {
            glow: 0.8 * (PI * k).sin(),
            ..Default::default()
        });
    }
    if !(0.0..Timing::HANDOFF).contains(&t) {
        return None;
    }
    let drop = (t < Timing::STREAK_DROP).then(|| ease_in(t / Timing::STREAK_DROP));
    let rk = (t - Timing::STREAK_DROP) / Timing::STREAK_RUN;
    let run = (0.0..1.0).contains(&rk).then(|| ease_std(rk));
    let streak_a = 1.0 - ease_in(progress(rk - 0.6, 0.4));
    // The glow rises as the heads meet and fades over EDGE_GLOW.
    let gk = (t - (Timing::STREAK - 0.08)) / (Timing::EDGE_GLOW + 0.08);
    let glow = if gk <= 0.0 {
        0.0
    } else if gk < 0.2 {
        gk / 0.2
    } else {
        1.0 - ease_out(((gk - 0.2) / 0.8).min(1.0))
    };
    Some(Handoff {
        drop,
        run,
        streak_a,
        glow,
    })
}

/// The glass sheen's phase (0..1), `t` s after the panel appeared; None
/// after it (and always in calm).
pub fn sheen(t: f64, calm: bool) -> Option<f64> {
    (!calm && (0.0..Timing::SHEEN).contains(&t)).then(|| ease_std(t / Timing::SHEEN))
}

/// Listening: the orbiting arc's angle (radians, 0 = right, clockwise) at
/// `t` s; still under calm.
pub fn orbit(t: f64, calm: bool) -> f64 {
    if calm { -PI / 2.0 } else { (t / Timing::ORBIT).rem_euclid(1.0) * TAU - PI / 2.0 }
}

/// A holo ripple `t` s after its peak: (radius growth 0..1, alpha).
pub fn ripple(t: f64) -> Option<(f64, f64)> {
    (0.0..Timing::RIPPLE).contains(&t).then(|| {
        let k = t / Timing::RIPPLE;
        (ease_out(k), 0.34 * (1.0 - k) * (1.0 - k))
    })
}

// ------------------------------------------------------------------ the state

/// Start times of the running effects (seconds on the overlay's clock).
#[derive(Clone, Debug)]
pub struct Fx {
    /// `ui_effects = "calm"` or Windows' animation effects off.
    pub calm: bool,
    pub birth_at: Option<f64>,
    pub dismiss_at: Option<f64>,
    pub handoff_at: Option<f64>,
    /// The birth grows the body (false: the orb already showed; ring,
    /// particles, scan and pulse play over the whole body).
    regrow: bool,
    /// Holo ripples (start times; a fixed ring of three).
    ripples: [f64; 3],
    next_ripple: usize,
    last_peak: f64,
}

impl Default for Fx {
    fn default() -> Self {
        Fx {
            calm: false,
            birth_at: None,
            dismiss_at: None,
            handoff_at: None,
            regrow: true,
            ripples: [f64::NEG_INFINITY; 3],
            next_ripple: 0,
            last_peak: f64::NEG_INFINITY,
        }
    }
}

impl Fx {
    /// The orb is summoned (start, Ctrl+Shift+Space, voice start). Calm: nothing (the orb fades in).
    pub fn summon(&mut self, now: f64, regrow: bool) {
        self.dismiss_at = None;
        if !self.calm {
            self.birth_at = Some(now);
            self.regrow = regrow;
        }
    }

    /// The orb goes away. Calm: nothing (it fades out). True if a collapse runs.
    pub fn dismiss(&mut self, now: f64) -> bool {
        self.birth_at = None;
        if self.calm {
            return false;
        }
        if self.dismiss_at.is_none() {
            self.dismiss_at = Some(now);
        }
        true
    }

    /// The orb is back before its collapse ended.
    pub fn cancel_dismiss(&mut self) {
        self.dismiss_at = None;
    }

    /// Gemini handed a job to Claude.
    pub fn handoff(&mut self, now: f64) {
        self.handoff_at = Some(now);
    }

    /// Listening: a voice peak (`raw` jumps above the smoothed level) starts a ripple.
    pub fn voice(&mut self, raw: f64, smooth: f64, now: f64) {
        if self.calm {
            return;
        }
        if raw > 0.30 && raw > smooth + 0.12 && now - self.last_peak >= Timing::RIPPLE_GAP {
            self.last_peak = now;
            self.ripples[self.next_ripple] = now;
            self.next_ripple = (self.next_ripple + 1) % self.ripples.len();
        }
    }

    pub fn birth(&self, now: f64) -> Option<Birth> {
        let b = self.birth_at.and_then(|at| birth(now - at))?;
        Some(if self.regrow { b } else { Birth { body: 1.0, body_a: 1.0, ..b } })
    }

    pub fn dismiss_frame(&self, now: f64) -> Option<Dismiss> {
        self.dismiss_at.and_then(|at| dismiss(now - at))
    }

    pub fn handoff_frame(&self, now: f64) -> Option<Handoff> {
        self.handoff_at.and_then(|at| handoff(now - at, self.calm))
    }

    /// The live ripples now: (growth, alpha), unused slots None.
    pub fn ripples(&self, now: f64) -> [Option<(f64, f64)>; 3] {
        self.ripples.map(|at| ripple(now - at))
    }

    /// Whether the dismiss collapse has finished (the orb window may hide).
    pub fn dismissed(&self, now: f64) -> bool {
        self.dismiss_at.is_some_and(|at| now - at >= Timing::DISMISS)
    }

    /// Whether anything of the orb's effects still moves (birth, collapse,
    /// ripples); the hand-off is the bar's.
    pub fn orb_active(&self, now: f64) -> bool {
        self.birth(now).is_some() || self.dismiss_frame(now).is_some() || self.ripples(now).iter().any(Option::is_some)
    }

    /// Whether any effect still needs frames. False: the timer may stop.
    pub fn active(&self, now: f64) -> bool {
        self.orb_active(now) || self.handoff_frame(now).is_some()
    }

    /// Forget what has ended (so `active` stays cheap and nothing restarts).
    pub fn settle(&mut self, now: f64) {
        if self.birth_at.is_some() && self.birth(now).is_none() {
            self.birth_at = None;
        }
        if self.handoff_at.is_some() && self.handoff_frame(now).is_none() {
            self.handoff_at = None;
        }
    }
}

// ------------------------------------------------------------------ the pill outline

/// A point `s` DIP along the outline of a capsule `w` x `h` (radius h/2),
/// from its top centre, clockwise (`dir` = 1) or anticlockwise (-1);
/// relative to the capsule's top-left. `s` runs to half the outline.
pub fn capsule_point(w: f64, h: f64, s: f64, dir: f64) -> (f64, f64) {
    let r = h / 2.0;
    let straight = ((w - h) / 2.0).max(0.0);
    let arc = PI * r;
    let s = s.clamp(0.0, straight * 2.0 + arc);
    let (dx, y) = if s <= straight {
        (s, 0.0)
    } else if s <= straight + arc {
        let a = (s - straight) / r; // 0..PI round the end
        let (sn, cs) = a.sin_cos();
        return (w / 2.0 + dir * (straight + r * sn), r - r * cs);
    } else {
        (straight - (s - straight - arc), h)
    };
    (w / 2.0 + dir * dx, y)
}

/// Half the capsule's outline (top centre to bottom centre).
pub fn capsule_half(w: f64, h: f64) -> f64 {
    let r = h / 2.0;
    (w - h).max(0.0) + PI * r
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_phase_is_in_the_motion_band_and_the_birth_ends_by_900_ms() {
        for d in Timing::PHASES {
            assert!((0.1..=0.4).contains(&d), "{d}");
        }
        const { assert!(Timing::BIRTH <= 0.9) };
        const { assert!(Timing::PULSE_AT + Timing::PULSE <= Timing::BIRTH + 1e-9) };
        const { assert!(Timing::SCAN_AT + Timing::SCAN <= Timing::BIRTH) };
        const { assert!(Timing::PARTICLE_STAGGER + Timing::PARTICLE <= Timing::BIRTH) };
        assert!((Timing::STREAK - 0.45).abs() < 1e-9, "the trail takes ~450 ms");
        assert!((Timing::DISMISS - 0.42).abs() < 1e-9 && (Timing::AFTERGLOW - 0.2).abs() < 1e-9);
    }

    #[test]
    fn the_birth_runs_ring_then_body_then_scan_then_pulse() {
        let at = |t: f64| birth(t).expect("running");
        // 0 ms: a spark and a tiny ring; no body yet.
        let b = at(0.0);
        assert!(b.spark > 0.99 && b.ring.0 < 3.0 && b.ring.1 > 0.8 && b.body == 0.0);
        // The ring grows and fades, monotonic, and is gone by 400 ms.
        let mut last = (0.0, 1.0);
        for i in 1..40 {
            let r = at(i as f64 * 0.01).ring;
            assert!(r.0 >= last.0 && r.1 <= last.1 + 1e-9, "{i}");
            last = r;
        }
        assert_eq!(at(0.41).ring.1, 0.0);
        // The body springs in with at most 4% overshoot and is whole by 700 ms.
        let mut peak: f64 = 0.0;
        for i in 0..90 {
            peak = peak.max(at(i as f64 * 0.01).body);
        }
        assert!(peak <= 1.04 && (at(0.70).body - 1.0).abs() < 0.04, "{peak}");
        assert!(at(0.18).body == 0.0 && at(0.40).body > 0.4);
        // The scan line only in its phase, top to bottom.
        assert!(at(0.40).scan.is_none() && at(0.75).scan.is_none());
        assert!(at(0.50).scan.unwrap() < at(0.65).scan.unwrap());
        // The pulse peaks mid-phase and ends at 900 ms.
        assert!(at(0.79).pulse > 0.95 && at(0.60).pulse == 0.0);
        assert!(birth(0.9).is_none() && birth(-0.01).is_none());
    }

    #[test]
    fn particles_converge_from_the_sides_and_below_and_land_in_the_orb() {
        let ps = particles();
        assert!(std::ptr::eq(ps, particles()), "computed once");
        for p in ps {
            // Never from above the orb (the screen's top edge is 40 DIP up).
            assert!(p.angle.sin() > -0.3, "{p:?}");
            let (x0, y0, _, a0) = particle_at(p, 0.0).expect("the field shows at 0 ms");
            assert!((x0.hypot(y0) - p.dist).abs() < 0.5 && a0 > 0.0);
            assert!(x0.abs() <= 50.0 && y0 <= 50.0, "inside the 112 DIP orb box");
            // Late in its flight it is near the centre and fading.
            let (x, y, _, a) = particle_at(p, p.delay + 0.37).expect("still flying");
            assert!(x.hypot(y) < 10.0 && a < a0.max(0.5), "{p:?}");
            assert!(particle_at(p, p.delay + Timing::PARTICLE).is_none());
        }
    }

    #[test]
    fn dismiss_collapses_to_a_point_then_a_200_ms_afterglow() {
        let d = dismiss(0.0).unwrap();
        assert!((d.body - 1.0).abs() < 1e-9 && d.glow < 0.01);
        let mid = dismiss(Timing::COLLAPSE - 0.001).unwrap();
        assert!(mid.body < 0.02 && mid.glow > 0.5);
        let late = dismiss(Timing::DISMISS - 0.005).unwrap();
        assert!(late.body == 0.0 && late.glow < 0.1 && late.flare < 1.0);
        assert!(dismiss(Timing::DISMISS).is_none());
    }

    #[test]
    fn the_handoff_drops_runs_round_the_pill_then_glows() {
        let h = handoff(0.05, false).unwrap();
        assert!(h.drop.is_some() && h.run.is_none() && h.glow == 0.0);
        let h = handoff(0.25, false).unwrap();
        assert!(h.drop.is_none() && h.run.unwrap() > 0.3);
        let h = handoff(0.47, false).unwrap();
        assert!(h.run.is_none() && h.glow > 0.7);
        assert!(handoff(Timing::HANDOFF - 0.01, false).unwrap().glow < 0.1);
        assert!(handoff(Timing::HANDOFF, false).is_none());
        // The heads run the whole half outline, round the end caps.
        let (w, hh) = (300.0, 34.0);
        let half = capsule_half(w, hh);
        assert_eq!(capsule_point(w, hh, 0.0, 1.0), (150.0, 0.0));
        let (x, y) = capsule_point(w, hh, half, 1.0);
        assert!((x - 150.0).abs() < 1e-6 && (y - hh).abs() < 1e-6);
        let (x, y) = capsule_point(w, hh, (w - hh) / 2.0 + PI * hh / 4.0, -1.0);
        assert!((x - 0.0).abs() < 1e-6 && (y - hh / 2.0).abs() < 1e-6, "{x} {y}");
    }

    #[test]
    fn calm_turns_everything_into_short_fades() {
        let mut fx = Fx { calm: true, ..Default::default() };
        fx.summon(1.0, true);
        assert!(fx.birth(1.1).is_none(), "no birth: the orb's own fade");
        assert!(!fx.dismiss(2.0) && fx.dismiss_frame(2.1).is_none());
        fx.voice(0.9, 0.1, 3.0);
        assert!(fx.ripples(3.1).iter().all(Option::is_none));
        assert_eq!(orbit(5.0, true), orbit(0.0, true));
        assert!(sheen(0.1, true).is_none());
        fx.handoff(4.0);
        let h = fx.handoff_frame(4.15).unwrap();
        assert!(h.drop.is_none() && h.run.is_none() && h.glow > 0.7, "only the edge glow");
        assert!(fx.handoff_frame(4.0 + Timing::CALM_GLOW + 1e-6).is_none());
        const { assert!(Timing::CALM_GLOW <= 0.3) };
    }

    #[test]
    fn the_timer_may_stop_once_every_effect_has_ended() {
        let mut fx = Fx::default();
        assert!(!fx.active(0.0), "nothing runs at rest");
        fx.summon(10.0, true);
        assert!(fx.active(10.0) && fx.active(10.89));
        assert!(!fx.active(10.9));
        fx.settle(10.9);
        assert!(fx.birth_at.is_none());
        fx.handoff(20.0);
        assert!(fx.active(20.7) && !fx.active(20.0 + Timing::HANDOFF + 1e-6));
        fx.voice(0.8, 0.2, 30.0);
        fx.voice(0.9, 0.2, 30.1); // within the gap: no second ripple
        assert_eq!(fx.ripples(30.15).iter().flatten().count(), 1);
        assert!(fx.active(30.69) && !fx.active(30.7 + 1e-6));
        assert!(fx.dismiss(40.0) && fx.active(40.4) && !fx.dismissed(40.4) && fx.dismissed(40.42));
        assert!(!fx.active(40.42));
        // A summon during the collapse cancels it and starts a birth.
        fx.dismiss_at = Some(50.0);
        fx.summon(50.1, true);
        assert!(fx.dismiss_at.is_none() && fx.birth(50.2).is_some());
        // Over an orb already showing, the body stays whole.
        fx.summon(60.0, false);
        let b = fx.birth(60.1).unwrap();
        assert!(b.body == 1.0 && b.body_a == 1.0 && b.ring.1 > 0.0);
    }

    #[test]
    fn listening_orbit_takes_2_4_s_and_ripples_fade() {
        let a0 = orbit(0.0, false);
        assert!((orbit(Timing::ORBIT, false) - a0).abs() < 1e-9);
        assert!((orbit(0.6, false) - a0 - PI / 2.0).abs() < 1e-9);
        let (g0, a) = ripple(0.0).unwrap();
        assert!(g0 == 0.0 && a > 0.3);
        assert!(ripple(0.69).unwrap().1 < 0.01 && ripple(0.7).is_none());
        assert!(sheen(0.3, false).is_some() && sheen(0.6, false).is_none());
    }
}
