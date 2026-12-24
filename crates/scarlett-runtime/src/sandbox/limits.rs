use std::ffi::{OsStr, OsString};

use crate::sandbox::SandboxError;

pub const MEMORY_LIMIT_ENV: &str = "SCARLETT_SANDBOX_MEMORY_LIMIT_BYTES";
pub const TASK_LIMIT_ENV: &str = "SCARLETT_SANDBOX_TASK_LIMIT";
pub const TMPFS_LIMIT_ENV: &str = "SCARLETT_SANDBOX_TMPFS_LIMIT_BYTES";

const MIB: u64 = 1_048_576;
const GIB: u64 = 1_073_741_824;

struct Bounds {
    name: &'static str,
    min: u64,
    default: u64,
    max: u64,
}

const MEMORY: Bounds = Bounds {
    name: MEMORY_LIMIT_ENV,
    min: GIB,
    // Compiling this repository's largest crate peaks at 10.2 GiB of address
    // space on two cores, so a tighter default would fail ordinary builds.
    default: 16 * GIB,
    max: 64 * GIB,
};
const TASKS: Bounds = Bounds {
    name: TASK_LIMIT_ENV,
    min: 64,
    default: 1024,
    max: 16_384,
};
const TMPFS: Bounds = Bounds {
    name: TMPFS_LIMIT_ENV,
    min: 16 * MIB,
    default: 256 * MIB,
    max: 8 * GIB,
};

impl Bounds {
    fn check(&self, value: u64) -> Result<u64, SandboxError> {
        if (self.min..=self.max).contains(&value) {
            Ok(value)
        } else {
            Err(self.invalid())
        }
    }

    fn read(&self, value: Option<OsString>) -> Result<u64, SandboxError> {
        let Some(value) = value else {
            return Ok(self.default);
        };
        let digits = value
            .to_str()
            .filter(|text| text.bytes().all(|byte| byte.is_ascii_digit()))
            .ok_or_else(|| self.invalid())?;
        self.check(digits.parse().map_err(|_| self.invalid())?)
    }

    fn invalid(&self) -> SandboxError {
        SandboxError::InvalidLimit {
            name: self.name,
            min: self.min,
            max: self.max,
        }
    }
}

/// Hard resource limits of one job. The fields are private and every
/// constructor checks the bounds, so no job can carry an unlimited value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceLimits {
    memory_bytes: u64,
    tasks: u64,
    tmpfs_bytes: u64,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            memory_bytes: MEMORY.default,
            tasks: TASKS.default,
            tmpfs_bytes: TMPFS.default,
        }
    }
}

impl ResourceLimits {
    pub fn new(memory_bytes: u64, tasks: u64, tmpfs_bytes: u64) -> Result<Self, SandboxError> {
        Ok(Self {
            memory_bytes: MEMORY.check(memory_bytes)?,
            tasks: TASKS.check(tasks)?,
            tmpfs_bytes: TMPFS.check(tmpfs_bytes)?,
        })
    }

    pub fn from_environment() -> Result<Self, SandboxError> {
        Self::from_lookup(|name| std::env::var_os(name))
    }

    fn from_lookup(lookup: impl Fn(&OsStr) -> Option<OsString>) -> Result<Self, SandboxError> {
        let read = |bounds: &Bounds| bounds.read(lookup(OsStr::new(bounds.name)));
        Ok(Self {
            memory_bytes: read(&MEMORY)?,
            tasks: read(&TASKS)?,
            tmpfs_bytes: read(&TMPFS)?,
        })
    }

    /// Address space of each process in the job.
    pub fn memory_bytes(&self) -> u64 {
        self.memory_bytes
    }

    /// Processes and threads of the whole job.
    pub fn tasks(&self) -> u64 {
        self.tasks
    }

    /// Size of each private tmpfs (`/tmp` and `/dev/shm`).
    pub fn tmpfs_bytes(&self) -> u64 {
        self.tmpfs_bytes
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::{OsStr, OsString};

    use super::{GIB, MEMORY_LIMIT_ENV, MIB, ResourceLimits, TASK_LIMIT_ENV, TMPFS_LIMIT_ENV};
    use crate::sandbox::SandboxError;

    fn with(name: &'static str, value: &'static str) -> Result<ResourceLimits, SandboxError> {
        ResourceLimits::from_lookup(|asked| {
            (asked == OsStr::new(name)).then(|| OsString::from(value))
        })
    }

    #[test]
    fn unset_limits_are_the_bounded_defaults() -> Result<(), SandboxError> {
        let limits = ResourceLimits::from_lookup(|_| None)?;
        assert_eq!(limits, ResourceLimits::default());
        // The defaults must themselves be admissible.
        assert_eq!(
            limits,
            ResourceLimits::new(limits.memory_bytes(), limits.tasks(), limits.tmpfs_bytes())?
        );
        Ok(())
    }

    #[test]
    fn valid_overrides_apply() -> Result<(), SandboxError> {
        assert_eq!(
            with(MEMORY_LIMIT_ENV, "2147483648")?.memory_bytes(),
            2 * GIB
        );
        assert_eq!(with(TASK_LIMIT_ENV, "64")?.tasks(), 64);
        assert_eq!(with(TMPFS_LIMIT_ENV, "16777216")?.tmpfs_bytes(), 16 * MIB);
        Ok(())
    }

    #[test]
    fn invalid_limits_are_errors_and_never_unlimited() {
        for name in [MEMORY_LIMIT_ENV, TASK_LIMIT_ENV, TMPFS_LIMIT_ENV] {
            for value in [
                "",
                "0",
                "1",
                "-1",
                "+4294967296",
                " 1073741824",
                "4G",
                "unlimited",
                "infinity",
                "18446744073709551615",
                "18446744073709551616",
            ] {
                assert!(
                    matches!(
                        with(name, value),
                        Err(SandboxError::InvalidLimit { name: failed, .. }) if failed == name
                    ),
                    "{name}={value:?} must be refused"
                );
            }
        }
        assert!(ResourceLimits::new(u64::MAX, 64, 16 * MIB).is_err());
        assert!(ResourceLimits::new(GIB, u64::MAX, 16 * MIB).is_err());
        assert!(ResourceLimits::new(GIB, 64, u64::MAX).is_err());
    }
}
