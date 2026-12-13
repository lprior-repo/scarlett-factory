use std::sync::{LazyLock, Mutex};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest as _, Sha256};

const LAB_SEED_ENV: &str = "SCARLETT_OAUTH_LAB_SEED";
const LAB_DATABASE_URL: &str = "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity";
const LAB_NODE_STARTUP_RANDOM_BYTES: usize = 176;

struct LabStream {
    seed: Vec<u8>,
    counter: u64,
    block: [u8; 32],
    used: usize,
}

impl LabStream {
    fn new(seed: Vec<u8>) -> Self {
        Self {
            seed,
            counter: 0,
            block: [0; 32],
            used: 32,
        }
    }

    fn fill(&mut self, out: &mut [u8]) {
        for byte in out {
            if self.used == self.block.len() {
                let mut hasher = Sha256::new();
                hasher.update(&self.seed);
                hasher.update(self.counter.to_be_bytes());
                self.block = hasher.finalize().into();
                self.counter += 1;
                self.used = 0;
            }
            *byte = self.block[self.used];
            self.used += 1;
        }
    }
}

fn lab_seed(get: impl Fn(&str) -> Option<String>) -> Option<Vec<u8>> {
    if get("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Some("yes")
        || get("DATABASE_URL").as_deref() != Some(LAB_DATABASE_URL)
    {
        return None;
    }
    get(LAB_SEED_ENV).map(String::into_bytes)
}

fn seeded_lab_stream(seed: Vec<u8>) -> LabStream {
    let mut stream = LabStream::new(seed);
    let mut startup = [0; LAB_NODE_STARTUP_RANDOM_BYTES];
    stream.fill(&mut startup);
    stream
}

static LAB: LazyLock<Option<Mutex<LabStream>>> = LazyLock::new(|| {
    lab_seed(|key| std::env::var(key).ok()).map(|seed| Mutex::new(seeded_lab_stream(seed)))
});

fn lab_stream() -> Option<&'static Mutex<LabStream>> {
    LAB.as_ref()
}

fn fill(out: &mut [u8]) {
    match lab_stream() {
        Some(stream) => stream
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .fill(out),
        None => SystemRandom::new()
            .fill(out)
            .expect("the OS random source is available"),
    }
}

pub(super) fn pkce() -> (String, String) {
    let mut bytes = [0_u8; 32];
    fill(&mut bytes);
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

pub(super) fn random_uuid() -> String {
    let mut bytes = [0_u8; 16];
    fill(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lab_stream_matches_block_definition() {
        let mut stream = LabStream::new(b"seed".to_vec());
        let mut out = [0_u8; 40];
        stream.fill(&mut out);
        let mut first = Sha256::new();
        first.update(b"seed");
        first.update(0_u64.to_be_bytes());
        let mut second = Sha256::new();
        second.update(b"seed");
        second.update(1_u64.to_be_bytes());
        let mut expected = first.finalize().to_vec();
        expected.extend_from_slice(&second.finalize()[..8]);
        assert_eq!(out.as_slice(), expected.as_slice());
    }

    #[test]
    fn uuid_has_version_four_and_variant_bits() {
        let uuid = random_uuid();
        assert_eq!(uuid.len(), 36);
        assert_eq!(&uuid[14..15], "4");
        assert!(matches!(&uuid[19..20], "8" | "9" | "a" | "b"));
    }

    #[test]
    fn pkce_challenge_is_s256_of_verifier() {
        let (verifier, challenge) = pkce();
        assert_eq!(verifier.len(), 43);
        assert_eq!(
            challenge,
            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
        );
    }

    #[test]
    fn lab_seed_requires_disposable_flag_and_exact_database() {
        let env = |db: Option<&str>, flag: Option<&str>| {
            let (db, flag) = (db.map(str::to_owned), flag.map(str::to_owned));
            move |key: &str| match key {
                "SCARLETT_PARITY_DISPOSABLE_DB" => flag.clone(),
                "DATABASE_URL" => db.clone(),
                LAB_SEED_ENV => Some("seed".to_owned()),
                _ => None,
            }
        };
        assert_eq!(
            lab_seed(env(Some(LAB_DATABASE_URL), Some("yes"))),
            Some(b"seed".to_vec())
        );
        assert_eq!(lab_seed(env(Some(LAB_DATABASE_URL), None)), None);
        assert_eq!(lab_seed(env(Some(LAB_DATABASE_URL), Some("no"))), None);
        assert_eq!(lab_seed(env(None, Some("yes"))), None);
        assert_eq!(
            lab_seed(env(
                Some("postgres://factory:factory@127.0.0.1:54347/scarlett_rust_parity"),
                Some("yes")
            )),
            None
        );
    }

    #[test]
    fn lab_stream_starts_after_original_node_boot_random_draws() {
        let mut stream = seeded_lab_stream(b"scarlett-oauth-start-lab".to_vec());
        let mut bytes = [0_u8; 32];
        stream.fill(&mut bytes);
        let verifier = URL_SAFE_NO_PAD.encode(bytes);
        assert_eq!(verifier, "DnyoU6nvBgGSn7jdl2whGdnUjtbP2yvXAffxWOsD_hU");
        assert_eq!(
            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
            "Hs8t3SjJwZT0bG4v0q3vsB1d7UHDl5jWHqtWZ83xUro"
        );
        let mut uuid = [0_u8; 16];
        stream.fill(&mut uuid);
        uuid[6] = (uuid[6] & 0x0f) | 0x40;
        uuid[8] = (uuid[8] & 0x3f) | 0x80;
        let hex: String = uuid.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(hex, "773cad22238a47928df0015c3aae93ba");
    }
}
