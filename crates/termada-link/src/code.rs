//! Pairing codes: 20 symbols from a set of 30 (about 98 bits), shown in
//! groups of four, good for ten minutes and one machine.

use std::time::{Duration, Instant};

use ring::rand::SecureRandom;

use crate::LinkError;

/// Symbols that cannot be mistaken for each other (no I, O, S, U, 0, 1).
const SYMBOLS: &[u8; 30] = b"23456789ABCDEFGHJKLMNPQRTVWXYZ";
/// Symbols in a code.
const LENGTH: usize = 20;
/// How long a code is good.
pub const OPEN_FOR: Duration = Duration::from_secs(600);
/// Wrong proofs before the invitation is withdrawn.
pub const WRONG_TRIES: u32 = 5;

/// An open invitation on the machine being reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    /// The code, without separators.
    pub code: String,
    /// The other machine may only look.
    pub view: bool,
    /// When it closes.
    pub until: Instant,
    /// Wrong proofs so far.
    pub wrong: u32,
}

impl Invitation {
    /// A new invitation with a fresh random code.
    pub fn new(view: bool) -> Result<Self, LinkError> {
        let rng = ring::rand::SystemRandom::new();
        let mut code = String::with_capacity(LENGTH);
        let mut byte = [0u8; 1];
        while code.len() < LENGTH {
            rng.fill(&mut byte)
                .map_err(|_| LinkError::Setup("no random numbers".into()))?;
            // 240 is the largest multiple of 30 under 256: no symbol is favoured.
            if byte[0] < 240 {
                code.push(char::from(SYMBOLS[usize::from(byte[0] % 30)]));
            }
        }
        Ok(Self {
            code,
            view,
            until: Instant::now() + OPEN_FOR,
            wrong: 0,
        })
    }

    /// The code as shown: `XXXX-XXXX-XXXX-XXXX-XXXX`.
    pub fn shown(&self) -> String {
        self.code
            .as_bytes()
            .chunks(4)
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect::<Vec<_>>()
            .join("-")
    }

    /// Whether it can still be used at `now`.
    pub fn open(&self, now: Instant) -> bool {
        now < self.until && self.wrong < WRONG_TRIES
    }
}

/// A typed code without separators or case, if it has the right shape.
pub fn normalize_code(typed: &str) -> Option<String> {
    let code: String = typed
        .chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (code.len() == LENGTH && code.bytes().all(|b| SYMBOLS.contains(&b))).then_some(code)
}
