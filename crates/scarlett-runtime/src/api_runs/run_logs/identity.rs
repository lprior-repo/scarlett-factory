use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LogId {
    Coordinator,
    Resources,
    Execution(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid run log identifier")]
pub struct InvalidLogId;

impl fmt::Display for LogId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Coordinator => formatter.write_str("coordinator"),
            Self::Resources => formatter.write_str("resources"),
            Self::Execution(number) => write!(formatter, "execution {number}"),
        }
    }
}

impl FromStr for LogId {
    type Err = InvalidLogId;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "coordinator" => Ok(Self::Coordinator),
            "resources" => Ok(Self::Resources),
            _ => {
                let digits = text.strip_prefix("execution ").ok_or(InvalidLogId)?;
                if digits.is_empty()
                    || digits.len() > 10
                    || !digits.bytes().all(|byte| byte.is_ascii_digit())
                    || (digits.len() > 1 && digits.starts_with('0'))
                {
                    return Err(InvalidLogId);
                }
                digits
                    .parse()
                    .map(Self::Execution)
                    .map_err(|_| InvalidLogId)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_log_names_round_trip_and_reject_aliases() {
        for (id, text) in [
            (LogId::Coordinator, "coordinator"),
            (LogId::Resources, "resources"),
            (LogId::Execution(0), "execution 0"),
            (LogId::Execution(7), "execution 7"),
            (LogId::Execution(u32::MAX), "execution 4294967295"),
        ] {
            assert_eq!(id.to_string(), text);
            assert_eq!(text.parse(), Ok(id));
        }
        for text in [
            "",
            "execution",
            "execution x",
            "execution ",
            "execution ١",
            "execution -0",
            "engine 1",
            "execution -1",
            "execution +1",
            "execution 01",
            "execution 1 ",
            "execution 4294967296",
            "resources\0",
        ] {
            assert_eq!(text.parse::<LogId>(), Err(InvalidLogId));
        }
    }
}
