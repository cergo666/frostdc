//! Sliding-window rate limiters and SSRF private-peer guards (hardening from DC++ Experimental).

use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// Returns `true` if `ip` is private, loopback, link-local, or unspecified.
pub fn is_private_or_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
        }
    }
}

/// Sliding-window per-peer rate limiter.
pub struct RateLimiter {
    window: Duration,
    max_per_peer: usize,
    max_global: usize,
    max_tracked_peers: usize,
    state: Mutex<LimiterState>,
}

struct LimiterState {
    global: VecDeque<Instant>,
    peers: HashMap<IpAddr, VecDeque<Instant>>,
}

impl RateLimiter {
    pub fn new(
        window: Duration,
        max_per_peer: usize,
        max_global: usize,
        max_tracked_peers: usize,
    ) -> Self {
        Self {
            window,
            max_per_peer,
            max_global,
            max_tracked_peers: max_tracked_peers.max(64),
            state: Mutex::new(LimiterState {
                global: VecDeque::new(),
                peers: HashMap::new(),
            }),
        }
    }

    pub fn allow(&self, peer: IpAddr) -> bool {
        let now = Instant::now();
        let cutoff = now.checked_sub(self.window).unwrap_or(now);
        let mut st = self.state.lock();

        while st.global.front().is_some_and(|&t| t < cutoff) {
            st.global.pop_front();
        }
        if st.global.len() >= self.max_global {
            return false;
        }

        if st.peers.len() >= self.max_tracked_peers && !st.peers.contains_key(&peer) {
            st.peers
                .retain(|_, q| q.back().is_some_and(|&t| t >= cutoff));
            if st.peers.len() >= self.max_tracked_peers {
                return false;
            }
        }

        let q = st.peers.entry(peer).or_default();
        while q.front().is_some_and(|&t| t < cutoff) {
            q.pop_front();
        }
        if q.len() >= self.max_per_peer {
            return false;
        }

        q.push_back(now);
        st.global.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limiter_enforces_peer_limit() {
        let rl = RateLimiter::new(Duration::from_secs(10), 2, 100, 128);
        let ip: IpAddr = "1.2.3.4".parse().unwrap();
        assert!(rl.allow(ip));
        assert!(rl.allow(ip));
        assert!(!rl.allow(ip));
    }

    #[test]
    fn private_ip_detection() {
        assert!(is_private_or_local_ip("192.168.1.1".parse().unwrap()));
        assert!(is_private_or_local_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_private_or_local_ip("8.8.8.8".parse().unwrap()));
    }
}
