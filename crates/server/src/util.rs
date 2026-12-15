//! Small helpers shared by the connection handler and storage.

use hearth_proto::{INVITE_ALPHABET, INVITE_LEN};

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).expect("OS random number generator");
    b
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// A fresh invite code, uniformly drawn from [`INVITE_ALPHABET`].
pub fn new_invite() -> String {
    let n = INVITE_ALPHABET.len();
    // Reject bytes above the largest multiple of the alphabet size, so every
    // character is equally likely.
    let limit = (256 / n * n) as u8;
    let mut code = String::with_capacity(INVITE_LEN);
    while code.len() < INVITE_LEN {
        for b in random::<16>() {
            if b < limit && code.len() < INVITE_LEN {
                code.push(INVITE_ALPHABET[b as usize % n] as char);
            }
        }
    }
    code
}

#[cfg(test)]
mod tests {
    #[test]
    fn invites_are_valid() {
        for _ in 0..200 {
            let code = super::new_invite();
            assert_eq!(
                hearth_proto::normalize_invite(&code).as_deref(),
                Some(&*code)
            );
        }
    }
}
