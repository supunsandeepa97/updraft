//! Instant start (21 Dec 2026): after a Live session ends, one session is
//! kept set up and idle for `live_warm_secs` (default 300), so the next
//! Ctrl+Shift+Space needs no connect. It sends nothing while warm (no mic, no
//! video, no keepalive): only its `setup` went out. The pure slot is here; the
//! glue (connect, close) is in `session.rs`.

use std::time::{Duration, Instant};

/// One warm item, its setup signature and when it was made.
#[derive(Debug)]
pub struct WarmSlot<T> {
    item: Option<(T, u64, Instant)>,
}

impl<T> Default for WarmSlot<T> {
    fn default() -> Self {
        WarmSlot::new()
    }
}

/// What `take` found.
#[derive(Debug, PartialEq)]
pub enum Taken<T> {
    /// Same setup and still fresh: use it.
    Use(T),
    /// Expired or set up differently: close it (and connect anew).
    Stale(T),
    Empty,
}

impl<T> WarmSlot<T> {
    pub const fn new() -> WarmSlot<T> {
        WarmSlot { item: None }
    }
    /// Keep `t`; returns the one it replaces (to close).
    pub fn put(&mut self, t: T, sig: u64, at: Instant) -> Option<T> {
        self.item.replace((t, sig, at)).map(|(o, _, _)| o)
    }
    /// Take it for a session with setup `sig`.
    pub fn take(&mut self, sig: u64, now: Instant, ttl: Duration) -> Taken<T> {
        match self.item.take() {
            None => Taken::Empty,
            Some((t, s, at)) if s == sig && now.saturating_duration_since(at) < ttl => Taken::Use(t),
            Some((t, _, _)) => Taken::Stale(t),
        }
    }
    /// The timer: an item older than `ttl` comes out (to close). A newer item
    /// put after this timer started is left alone.
    pub fn expire(&mut self, now: Instant, ttl: Duration) -> Option<T> {
        if self.item.as_ref().is_some_and(|(_, _, at)| now.saturating_duration_since(*at) >= ttl) {
            return self.item.take().map(|(t, _, _)| t);
        }
        None
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_empty(&self) -> bool {
        self.item.is_none()
    }
}

/// A stable signature of a setup (model, tool list, base prompt) for this process.
pub fn signature(parts: &[&str]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    for p in parts {
        p.hash(&mut h);
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_warm_session_is_used_once_while_fresh_and_same() {
        let ttl = Duration::from_secs(300);
        let t0 = Instant::now();
        let mut s: WarmSlot<&str> = WarmSlot::new();
        assert_eq!(s.take(1, t0, ttl), Taken::Empty);
        assert_eq!(s.put("a", 1, t0), None);
        assert_eq!(s.take(1, t0 + Duration::from_secs(10), ttl), Taken::Use("a"));
        assert!(s.is_empty(), "taken once");
        // Another setup (a tray toggle changed the tools): closed, not used.
        s.put("b", 1, t0);
        assert_eq!(s.take(2, t0, ttl), Taken::Stale("b"));
        // Too old: closed, not used.
        s.put("c", 1, t0);
        assert_eq!(s.take(1, t0 + ttl, ttl), Taken::Stale("c"));
        // The timer closes it at ttl, but never a newer one.
        s.put("d", 1, t0);
        assert_eq!(s.expire(t0 + Duration::from_secs(299), ttl), None);
        assert_eq!(s.expire(t0 + ttl, ttl), Some("d"));
        s.put("e", 1, t0 + Duration::from_secs(200));
        assert_eq!(s.expire(t0 + ttl, ttl), None, "a newer warm session stays");
        assert_eq!(s.put("f", 1, t0), Some("e"), "a replaced one comes back to be closed");
        assert_eq!(signature(&["m", "p"]), signature(&["m", "p"]));
        assert_ne!(signature(&["m", "p"]), signature(&["m", "q"]));
    }
}
