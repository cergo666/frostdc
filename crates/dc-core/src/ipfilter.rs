//! CIDR-based IP filter for blocking unwanted peers or ranges.

use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpRange {
    network: IpAddr,
    prefix: u8,
    pub reason: String,
}

#[derive(Clone, Debug, Default)]
pub struct IpFilter {
    rules: Vec<IpRange>,
}

impl IpFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_cidr(&mut self, cidr: &str, reason: impl Into<String>) -> bool {
        let (addr_s, prefix_s) = match cidr.trim().split_once('/') {
            Some(pair) => pair,
            None => (cidr.trim(), ""),
        };
        let Ok(addr) = addr_s.parse::<IpAddr>() else {
            return false;
        };
        let max_bits = match addr {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        let prefix = if prefix_s.is_empty() {
            max_bits
        } else {
            match prefix_s.parse::<u8>() {
                Ok(p) if p <= max_bits => p,
                _ => return false,
            }
        };
        self.rules.push(IpRange {
            network: addr,
            prefix,
            reason: reason.into(),
        });
        true
    }

    pub fn clear(&mut self) {
        self.rules.clear();
    }

    pub fn is_blocked(&self, ip: IpAddr) -> bool {
        self.rules
            .iter()
            .any(|r| matches_cidr(ip, r.network, r.prefix))
    }

    pub fn rules(&self) -> &[IpRange] {
        &self.rules
    }
}

fn matches_cidr(ip: IpAddr, net: IpAddr, prefix: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            if prefix == 0 {
                return true;
            }
            let mask = u32::MAX << (32 - prefix);
            (u32::from(a) & mask) == (u32::from(b) & mask)
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            if prefix == 0 {
                return true;
            }
            let mask = u128::MAX << (128 - prefix);
            (u128::from(a) & mask) == (u128::from(b) & mask)
        }
        _ => false,
    }
}

#[allow(dead_code)]
fn _keep_types(_: Ipv4Addr, _: Ipv6Addr) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cidr_matching_v4_and_v6() {
        let mut f = IpFilter::new();
        assert!(f.add_cidr("10.0.0.0/8", "lan"));
        assert!(f.add_cidr("2001:db8::/32", "doc"));
        assert!(f.is_blocked("10.42.1.5".parse().unwrap()));
        assert!(!f.is_blocked("11.0.0.1".parse().unwrap()));
        assert!(f.is_blocked("2001:db8::1234".parse().unwrap()));
    }
}
