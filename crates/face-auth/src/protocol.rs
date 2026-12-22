//! What `face-auth --serve` tells the lock screen: one byte, then end of file.
//!
//! The client sends nothing. It must keep both directions of the connection
//! open while it waits, because shutting one down counts as leaving.

/// Where systemd listens on behalf of `face-auth --serve`.
#[allow(dead_code)] // for the client side
pub const SOCKET: &str = "/run/face-auth.sock";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Match,
    NoMatch,
    /// No face was judged: refused, stopped, or an error.
    NoVerdict,
}

impl Verdict {
    pub fn to_byte(self) -> u8 {
        match self {
            Self::Match => b'Y',
            Self::NoMatch => b'N',
            Self::NoVerdict => b'E',
        }
    }

    #[allow(dead_code)] // for the client side
    pub fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            b'Y' => Some(Self::Match),
            b'N' => Some(Self::NoMatch),
            b'E' => Some(Self::NoVerdict),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_bytes_are_not_verdicts() {
        for byte in 0..=u8::MAX {
            let expected = match byte {
                b'Y' => Some(Verdict::Match),
                b'N' => Some(Verdict::NoMatch),
                b'E' => Some(Verdict::NoVerdict),
                _ => None,
            };
            assert_eq!(Verdict::from_byte(byte), expected, "{byte}");
            if let Some(verdict) = expected {
                assert_eq!(verdict.to_byte(), byte);
            }
        }
    }
}
