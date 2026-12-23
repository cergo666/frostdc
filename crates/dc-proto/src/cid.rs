//! ADC Client ID (CID) and Private ID (PID).

use crate::base32::Hash192;
use crate::tiger::tiger_digest;
use crate::ProtoError;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct Pid(pub Hash192);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct Cid(pub Hash192);

impl Pid {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 24];
        rand::thread_rng().fill_bytes(&mut bytes);
        Self(Hash192(bytes))
    }

    pub fn to_cid(&self) -> Cid {
        Cid::from_pid(self)
    }

    pub fn as_bytes(&self) -> &[u8; 24] {
        self.0.as_bytes()
    }

    pub fn to_base32(&self) -> String {
        self.0.to_base32()
    }
}

impl Cid {
    pub fn from_pid(pid: &Pid) -> Self {
        Self(Hash192(tiger_digest(pid.as_bytes())))
    }

    pub fn from_nmdc_nick(nick: &str, hub_url: &str) -> Self {
        let mut data = Vec::with_capacity(nick.len() + 1 + hub_url.len());
        data.extend_from_slice(nick.as_bytes());
        data.push(b'@');
        data.extend_from_slice(hub_url.as_bytes());
        Self(Hash192(tiger_digest(&data)))
    }

    pub fn as_bytes(&self) -> &[u8; 24] {
        self.0.as_bytes()
    }

    pub fn is_zero(&self) -> bool {
        self.0.is_zero()
    }

    pub fn to_base32(&self) -> String {
        self.0.to_base32()
    }

    pub fn xor_distance(&self, other: &Self) -> Hash192 {
        self.0.xor_distance(&other.0)
    }
}

impl fmt::Debug for Pid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_base32())
    }
}

impl fmt::Display for Pid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_base32())
    }
}

impl FromStr for Pid {
    type Err = ProtoError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(Hash192::from_str(s)?))
    }
}

impl fmt::Debug for Cid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_base32())
    }
}

impl fmt::Display for Cid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_base32())
    }
}

impl FromStr for Cid {
    type Err = ProtoError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(Hash192::from_str(s)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_to_cid_is_deterministic() {
        let pid = Pid::generate();
        let c1 = pid.to_cid();
        let c2 = Cid::from_pid(&pid);
        assert_eq!(c1, c2);
        assert_eq!(c1.to_base32().len(), 39);
        assert_eq!(Cid::from_str(&c1.to_base32()).unwrap(), c1);
    }
}
