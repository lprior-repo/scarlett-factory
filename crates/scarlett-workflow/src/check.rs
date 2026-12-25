//! The commands a workflow may run.
//!
//! A workflow script never reaches a shell. It is read into one of these
//! before the run starts, and anything else is refused.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    CargoTest {
        package: String,
        filter: Option<String>,
    },
    CargoCheck {
        package: String,
    },
}

impl Check {
    pub fn parse(script: &str) -> Result<Self, String> {
        let words = shlex::split(script).unwrap_or_default();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let check = match words.as_slice() {
            ["cargo", "test", "--locked", "-p", package] => Self::CargoTest {
                package: name(package)?,
                filter: None,
            },
            ["cargo", "test", "--locked", "-p", package, filter] => Self::CargoTest {
                package: name(package)?,
                filter: Some(name(filter)?),
            },
            ["cargo", "check", "--locked", "-p", package] => Self::CargoCheck {
                package: name(package)?,
            },
            _ => {
                return Err(format!(
                    "`{script}` is not allowed; use `cargo test --locked -p <package> [<filter>]` \
                     or `cargo check --locked -p <package>`"
                ));
            }
        };
        Ok(check)
    }
}

/// A package or test name. It cannot be read as a flag or hold a separator.
fn name(word: &str) -> Result<String, String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':');
    if word.is_empty() || word.starts_with('-') || !word.chars().all(plain) {
        return Err(format!("`{word}` is not a package or test name"));
    }
    Ok(word.to_owned())
}

impl fmt::Display for Check {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CargoTest {
                package,
                filter: Some(filter),
            } => write!(f, "cargo test --locked -p {package} {filter}"),
            Self::CargoTest {
                package,
                filter: None,
            } => write!(f, "cargo test --locked -p {package}"),
            Self::CargoCheck { package } => write!(f, "cargo check --locked -p {package}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_commands_are_read() {
        let test = Check::parse("cargo test --locked -p 'scarlett-core' board::rules");
        assert_eq!(
            test,
            Ok(Check::CargoTest {
                package: "scarlett-core".into(),
                filter: Some("board::rules".into()),
            })
        );
        for refused in [
            "",
            "rm -rf /",
            "cargo test",
            "cargo test --locked -p a; rm -rf /",
            "cargo test --locked -p --config",
            "cargo test --locked -p a -- --nocapture",
            "cargo test --locked -p $(id)",
            "cargo check --locked -p a && true",
            "cargo test --locked -p 'unclosed",
        ] {
            assert!(Check::parse(refused).is_err(), "{refused}");
        }
    }
}
