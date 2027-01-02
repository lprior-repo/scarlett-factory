#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Direction {
    #[default]
    LeftRight,
    TopBottom,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LeftRight => "LR",
            Self::TopBottom => "TB",
        }
    }
}

pub fn stage_status(status: &str) -> &'static str {
    match status {
        "running" => "Running",
        "retrying" => "Retrying",
        "succeeded" => "Succeeded",
        "partially_succeeded" => "Partial",
        "failed" => "Failed",
        "skipped" => "Skipped",
        "cancelled" => "Cancelled",
        _ => "Pending",
    }
}

pub fn zoom(current: u16, delta: i8, direction: Direction) -> u16 {
    let maximum = match direction {
        Direction::LeftRight => 400,
        Direction::TopBottom => 200,
    };
    let stepped = if delta > 0 {
        current.saturating_mul(5) / 4
    } else {
        current.saturating_mul(4) / 5
    };
    stepped.clamp(25, maximum)
}
