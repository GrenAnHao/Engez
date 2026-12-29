/// Monotonic latest-request sequence guard for ignoring stale async responses.
///
/// Every new logical request calls [`LatestRequestGuard::begin`] to claim a fresh non-zero
/// sequence number. Responses carrying an older sequence are ignored by `is_current`.
/// [`LatestRequestGuard::invalidate`] bumps the sequence without issuing a new request
/// (used when the user cancels a popover, stops playback, or switches scenario).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LatestRequestGuard {
    current: u64,
}

impl LatestRequestGuard {
    pub const fn new() -> Self {
        Self { current: 0 }
    }

    /// Claims the next non-zero sequence number and marks it as current.
    pub fn begin(&mut self) -> u64 {
        self.current = self.next_value();
        self.current
    }

    /// Invalidates all previously issued sequence numbers.
    pub fn invalidate(&mut self) {
        self.current = self.next_value();
    }

    pub const fn current(&self) -> u64 {
        self.current
    }

    pub fn is_current(&self, seq: u64) -> bool {
        seq != 0 && seq == self.current
    }

    fn next_value(&self) -> u64 {
        let next = self.current.wrapping_add(1);
        if next == 0 { 1 } else { next }
    }
}

#[cfg(test)]
mod tests {
    use super::LatestRequestGuard;

    #[test]
    fn begins_strictly_monotonic_and_ignores_stale_and_zero() {
        let mut g = LatestRequestGuard::new();
        assert_eq!(g.current(), 0);
        assert!(!g.is_current(0));

        let s1 = g.begin();
        assert_eq!(s1, 1);
        assert!(g.is_current(s1));

        g.invalidate();
        assert!(!g.is_current(s1));
        assert_ne!(g.current(), 0);

        let s2 = g.begin();
        assert!(s2 > s1);
        assert!(g.is_current(s2));
        assert!(!g.is_current(s1));
        assert!(!g.is_current(0));
    }

    #[test]
    fn wraps_skipping_zero_and_preserving_current_invariant() {
        let mut g = LatestRequestGuard {
            current: u64::MAX - 1,
        };
        let last = g.begin();
        assert_eq!(last, u64::MAX);
        assert!(g.is_current(last));
        let wrapped = g.begin();
        assert_eq!(wrapped, 1);
        assert!(g.is_current(wrapped));
        assert!(!g.is_current(0));
    }
}
