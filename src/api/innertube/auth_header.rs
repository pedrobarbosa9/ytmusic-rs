//! Geração do header `Authorization: SAPISIDHASH <ts>_<sha1>`.
//!
//! hash = SHA1("<unix_ts> <SAPISID> <origin>") em hexadecimal minúsculo.

use sha1::{Digest, Sha1};

pub fn sapisid_hash(sapisid: &str, origin: &str, unix_ts: u64) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("{unix_ts} {sapisid} {origin}").as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(40);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    format!("SAPISIDHASH {unix_ts}_{hex}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vector() {
        // Valor conferido com: printf '1700000000 abc/DEF123 https://music.youtube.com' | sha1sum
        assert_eq!(
            sapisid_hash("abc/DEF123", "https://music.youtube.com", 1_700_000_000),
            "SAPISIDHASH 1700000000_2bb813013bbb5ee768dd05c1e3dd320d7347cce4"
        );
    }
}
