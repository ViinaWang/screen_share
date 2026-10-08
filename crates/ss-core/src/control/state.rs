//! Who may control the shared display. Pure state machine (no I/O), driven by the RTC engine.
//!
//! Rules:
//! * At most one controller. Any viewer may request control; the sharer approves or denies.
//! * Approving (or the sharer handing control over directly) revokes the current controller first.
//! * A denied viewer must wait [`CONTROL_DENY_COOLDOWN_MS`] before asking again.
//! * Unanswered requests expire after [`CONTROL_REQUEST_TIMEOUT_MS`].
//! * Every change of controller bumps the grant number; input carrying an older grant is dropped.
//! * A request presenting the sharer's control key is granted at once while nobody controls;
//!   while someone does, it is an ordinary request. A wrong key is refused.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use ss_protocol::{CONTROL_DENY_COOLDOWN_MS, CONTROL_REQUEST_TIMEOUT_MS, ControlNotice, ControlRole, ViewerId};

/// A state change one viewer should be told about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notify {
    pub viewer: ViewerId,
    pub notice: ControlNotice,
}

/// Outcome of a request that presents a control key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyDecision {
    /// Valid key and nobody controls: hand control over without asking.
    Grant,
    /// Valid key, but someone else controls: treat as an ordinary request.
    AskSharer,
    /// No key configured, or the key does not match.
    Reject,
}

/// Compares in time independent of where the inputs differ.
fn key_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Debug, Clone)]
struct Pending {
    viewer: ViewerId,
    since: Instant,
}

#[derive(Debug, Default)]
pub struct ControlState {
    controller: Option<ViewerId>,
    grant: u32,
    /// Oldest first.
    pending: Vec<Pending>,
    cooldown_until: HashMap<ViewerId, Instant>,
}

fn ms(d: Duration) -> u32 {
    d.as_millis().min(u32::MAX as u128) as u32
}

impl ControlState {
    pub fn controller(&self) -> Option<&ViewerId> {
        self.controller.as_ref()
    }

    pub fn grant(&self) -> u32 {
        self.grant
    }

    /// Pending requests, oldest first.
    pub fn pending(&self) -> impl Iterator<Item = &ViewerId> {
        self.pending.iter().map(|p| &p.viewer)
    }

    pub fn role(&self, viewer: &ViewerId) -> ControlRole {
        if self.controller.as_ref() == Some(viewer) {
            ControlRole::Controller
        } else if self.pending.iter().any(|p| &p.viewer == viewer) {
            ControlRole::Pending
        } else {
            ControlRole::None
        }
    }

    /// Input from `viewer` stamped with grant `g` may be applied.
    pub fn accepts(&self, viewer: &ViewerId, g: u32) -> bool {
        self.controller.as_ref() == Some(viewer) && self.grant == g
    }

    /// Decides a request from `viewer` presenting `presented`, given the sharer's key `expected`.
    pub fn check_key(&self, viewer: &ViewerId, expected: Option<&str>, presented: &str) -> KeyDecision {
        match expected {
            Some(k) if key_eq(k, presented) => match &self.controller {
                None => KeyDecision::Grant,
                Some(c) if c == viewer => KeyDecision::Grant,
                Some(_) => KeyDecision::AskSharer,
            },
            _ => KeyDecision::Reject,
        }
    }

    /// A viewer asks for control. `Err` carries the notice for a refused request.
    pub fn request(&mut self, viewer: &ViewerId, now: Instant) -> Result<(), ControlNotice> {
        if self.role(viewer) != ControlRole::None {
            return Ok(()); // already controller or already waiting
        }
        if let Some(until) = self.cooldown_until.get(viewer).copied() {
            if now < until {
                return Err(ControlNotice::TooSoon { retry_after_ms: ms(until - now).max(1) });
            }
            self.cooldown_until.remove(viewer);
        }
        self.pending.push(Pending { viewer: viewer.clone(), since: now });
        Ok(())
    }

    /// The viewer withdraws its request. Returns whether there was one.
    pub fn cancel(&mut self, viewer: &ViewerId) -> bool {
        let before = self.pending.len();
        self.pending.retain(|p| &p.viewer != viewer);
        before != self.pending.len()
    }

    /// The controller gives control back. Returns whether `viewer` was the controller.
    pub fn release(&mut self, viewer: &ViewerId) -> bool {
        if self.controller.as_ref() != Some(viewer) {
            return false;
        }
        self.controller = None;
        self.grant += 1;
        true
    }

    /// Sharer approves a pending request. `None` if `viewer` has no pending request.
    pub fn approve(&mut self, viewer: &ViewerId) -> Option<Vec<Notify>> {
        if !self.cancel(viewer) {
            return None;
        }
        Some(self.hand_to(viewer))
    }

    /// Sharer hands control to `viewer` directly (no request needed).
    pub fn give(&mut self, viewer: &ViewerId) -> Vec<Notify> {
        self.cancel(viewer);
        if self.controller.as_ref() == Some(viewer) {
            return vec![];
        }
        self.hand_to(viewer)
    }

    fn hand_to(&mut self, viewer: &ViewerId) -> Vec<Notify> {
        let mut out = vec![];
        if let Some(old) = self.controller.take() {
            out.push(Notify { viewer: old, notice: ControlNotice::Transferred { to: viewer.clone() } });
        }
        self.controller = Some(viewer.clone());
        self.grant += 1;
        out.push(Notify { viewer: viewer.clone(), notice: ControlNotice::Granted });
        out
    }

    /// Sharer denies a pending request. `None` if `viewer` has no pending request.
    pub fn deny(&mut self, viewer: &ViewerId, now: Instant) -> Option<Notify> {
        if !self.cancel(viewer) {
            return None;
        }
        self.cooldown_until.insert(viewer.clone(), now + Duration::from_millis(CONTROL_DENY_COOLDOWN_MS as u64));
        Some(Notify { viewer: viewer.clone(), notice: ControlNotice::Denied { retry_after_ms: CONTROL_DENY_COOLDOWN_MS } })
    }

    /// Sharer takes control back. Returns the notice for the former controller, if any.
    pub fn revoke(&mut self) -> Option<Notify> {
        let old = self.controller.take()?;
        self.grant += 1;
        Some(Notify { viewer: old, notice: ControlNotice::Revoked })
    }

    /// The viewer left (closed the page, connection lost). Returns whether it was the controller.
    pub fn remove_viewer(&mut self, viewer: &ViewerId) -> bool {
        self.cancel(viewer);
        self.cooldown_until.remove(viewer);
        self.release(viewer)
    }

    /// Drops requests older than the timeout and returns the notices for them.
    pub fn expire(&mut self, now: Instant) -> Vec<Notify> {
        let timeout = Duration::from_millis(CONTROL_REQUEST_TIMEOUT_MS as u64);
        let mut out = vec![];
        self.pending.retain(|p| {
            let keep = now.saturating_duration_since(p.since) < timeout;
            if !keep {
                out.push(Notify { viewer: p.viewer.clone(), notice: ControlNotice::Expired });
            }
            keep
        });
        self.cooldown_until.retain(|_, until| *until > now);
        out
    }

    /// When the next request expires (for scheduling).
    pub fn next_expiry(&self) -> Option<Instant> {
        self.pending.iter().map(|p| p.since + Duration::from_millis(CONTROL_REQUEST_TIMEOUT_MS as u64)).min()
    }

    /// Control became impossible (share stopped / switched to a window): drop the controller and
    /// every request. Returns the viewers that lost something.
    pub fn reset(&mut self) -> Vec<ViewerId> {
        let mut out: Vec<ViewerId> = self.pending.drain(..).map(|p| p.viewer).collect();
        if let Some(c) = self.controller.take() {
            self.grant += 1;
            out.push(c);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> ViewerId {
        s.to_string()
    }

    #[test]
    fn request_approve_and_handover() {
        let t0 = Instant::now();
        let mut s = ControlState::default();
        assert_eq!(s.request(&v("a"), t0), Ok(()));
        assert_eq!(s.role(&v("a")), ControlRole::Pending);
        // Approving makes `a` the controller.
        let n = s.approve(&v("a")).unwrap();
        assert_eq!(n, vec![Notify { viewer: v("a"), notice: ControlNotice::Granted }]);
        let g1 = s.grant();
        assert!(s.accepts(&v("a"), g1));

        // `b` asks; on approval `a` is revoked first, then `b` is granted.
        s.request(&v("b"), t0).unwrap();
        assert_eq!(s.role(&v("a")), ControlRole::Controller, "a keeps control while b waits");
        let n = s.approve(&v("b")).unwrap();
        assert_eq!(
            n,
            vec![
                Notify { viewer: v("a"), notice: ControlNotice::Transferred { to: v("b") } },
                Notify { viewer: v("b"), notice: ControlNotice::Granted },
            ]
        );
        assert_eq!(s.controller(), Some(&v("b")));
        // Input still in flight from `a` (old grant) is rejected, as is `b` with `a`'s grant.
        assert!(!s.accepts(&v("a"), g1));
        assert!(!s.accepts(&v("b"), g1));
        assert!(s.accepts(&v("b"), s.grant()));
    }

    #[test]
    fn deny_starts_cooldown() {
        let t0 = Instant::now();
        let mut s = ControlState::default();
        s.request(&v("a"), t0).unwrap();
        let n = s.deny(&v("a"), t0).unwrap();
        assert_eq!(n.notice, ControlNotice::Denied { retry_after_ms: CONTROL_DENY_COOLDOWN_MS });
        assert_eq!(s.role(&v("a")), ControlRole::None);
        // Too soon.
        let t1 = t0 + Duration::from_millis(1000);
        assert_eq!(s.request(&v("a"), t1), Err(ControlNotice::TooSoon { retry_after_ms: 2000 }));
        // After the cooldown the request goes through.
        let t2 = t0 + Duration::from_millis(CONTROL_DENY_COOLDOWN_MS as u64);
        assert_eq!(s.request(&v("a"), t2), Ok(()));
        assert_eq!(s.role(&v("a")), ControlRole::Pending);
    }

    #[test]
    fn requests_expire() {
        let t0 = Instant::now();
        let mut s = ControlState::default();
        s.request(&v("a"), t0).unwrap();
        s.request(&v("b"), t0 + Duration::from_secs(10)).unwrap();
        assert!(s.expire(t0 + Duration::from_secs(29)).is_empty());
        let n = s.expire(t0 + Duration::from_secs(30));
        assert_eq!(n, vec![Notify { viewer: v("a"), notice: ControlNotice::Expired }]);
        assert_eq!(s.pending().collect::<Vec<_>>(), vec![&v("b")]);
        assert_eq!(s.next_expiry(), Some(t0 + Duration::from_secs(40)));
        // Expiry is not a denial: no cooldown.
        assert_eq!(s.request(&v("a"), t0 + Duration::from_secs(31)), Ok(()));
    }

    #[test]
    fn give_revoke_release_and_leave() {
        let t0 = Instant::now();
        let mut s = ControlState::default();
        // Direct grant without a request; a pending request of the same viewer is consumed.
        s.request(&v("a"), t0).unwrap();
        assert_eq!(s.give(&v("a")), vec![Notify { viewer: v("a"), notice: ControlNotice::Granted }]);
        assert_eq!(s.pending().count(), 0);
        assert!(s.give(&v("a")).is_empty(), "giving to the current controller is a no-op");

        let g = s.grant();
        assert_eq!(s.revoke(), Some(Notify { viewer: v("a"), notice: ControlNotice::Revoked }));
        assert!(s.grant() > g);
        assert_eq!(s.revoke(), None);

        s.give(&v("b"));
        assert!(!s.release(&v("a")), "only the controller can release");
        assert!(s.release(&v("b")));
        assert_eq!(s.controller(), None);

        s.give(&v("c"));
        s.request(&v("d"), t0).unwrap();
        assert!(!s.remove_viewer(&v("d")));
        assert_eq!(s.pending().count(), 0);
        assert!(s.remove_viewer(&v("c")));
        assert_eq!(s.controller(), None);
    }

    #[test]
    fn duplicate_requests_and_unknown_decisions() {
        let t0 = Instant::now();
        let mut s = ControlState::default();
        s.request(&v("a"), t0).unwrap();
        s.request(&v("a"), t0).unwrap();
        assert_eq!(s.pending().count(), 1);
        assert!(s.approve(&v("x")).is_none());
        assert!(s.deny(&v("x"), t0).is_none());
        s.give(&v("a"));
        assert_eq!(s.request(&v("a"), t0), Ok(()), "controller asking again is a no-op");
        assert_eq!(s.role(&v("a")), ControlRole::Controller);
    }

    #[test]
    fn control_key() {
        let mut s = ControlState::default();
        let key = "ab".repeat(32);
        assert_eq!(s.check_key(&v("a"), Some(&key), &key), KeyDecision::Grant);
        assert_eq!(s.check_key(&v("a"), Some(&key), &"ac".repeat(32)), KeyDecision::Reject);
        assert_eq!(s.check_key(&v("a"), Some(&key), "ab"), KeyDecision::Reject);
        assert_eq!(s.check_key(&v("a"), None, &key), KeyDecision::Reject);
        assert_eq!(s.check_key(&v("a"), None, ""), KeyDecision::Reject);
        // Somebody else controls: the key does not take over, the sharer decides.
        s.give(&v("b"));
        assert_eq!(s.check_key(&v("a"), Some(&key), &key), KeyDecision::AskSharer);
        assert_eq!(s.check_key(&v("b"), Some(&key), &key), KeyDecision::Grant);
    }

    #[test]
    fn reset_drops_everything() {
        let t0 = Instant::now();
        let mut s = ControlState::default();
        s.give(&v("a"));
        s.request(&v("b"), t0).unwrap();
        let mut lost = s.reset();
        lost.sort();
        assert_eq!(lost, vec![v("a"), v("b")]);
        assert_eq!(s.controller(), None);
        assert_eq!(s.pending().count(), 0);
    }
}
