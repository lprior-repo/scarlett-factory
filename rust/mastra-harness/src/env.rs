//! Side-effect boundary: wall clock, identifiers, and sleeping between retries.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub trait Env: Sync {
    /// Current time as an ISO-8601 UTC string with milliseconds.
    fn now_iso(&self) -> String;
    /// A fresh UUID-shaped identifier.
    fn new_id(&self) -> String;
    fn sleep_ms(&self, ms: u64) -> impl Future<Output = ()> + Send;
}

/// Real clock, random ids, and thread sleep.
#[derive(Default)]
pub struct SystemEnv {
    counter: AtomicU64,
}

impl Env for SystemEnv {
    fn now_iso(&self) -> String {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO);
        iso_from_unix_ms(u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
    }

    fn new_id(&self) -> String {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(n);
        let hi = hasher.finish();
        hasher.write_u64(hi);
        let lo = hasher.finish();
        uuid_v4_shape(u128::from(hi) << 64 | u128::from(lo))
    }

    fn sleep_ms(&self, ms: u64) -> impl Future<Output = ()> + Send {
        tokio::time::sleep(Duration::from_millis(ms))
    }
}

/// Formats 128 bits as a version-4, RFC 4122 variant UUID string.
pub fn uuid_v4_shape(bits: u128) -> String {
    let b = bits & !(0xf000 << 64) | (0x4000 << 64);
    let b = b & !(0xc000 << 48) | (0x8000 << 48);
    let hex = format!("{b:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Converts Unix milliseconds to `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn iso_from_unix_ms(ms: u64) -> String {
    let secs = ms / 1000;
    let millis = ms % 1000;
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Howard Hinnant's days-from-epoch to proleptic Gregorian date.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}
