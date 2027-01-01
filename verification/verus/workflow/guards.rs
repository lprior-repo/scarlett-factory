macro_rules! workflow_fits {
    ($used:ident, $add:ident, $cap:ident) => {{
        let admitted = $add <= $cap && $used <= $cap - $add;
        if admitted {
            assert!(match $used.checked_add($add) {
                Some(total) => total <= $cap,
                None => false,
            });
        }
        admitted
    }};
}

macro_rules! workflow_may_fire {
    ($fired:ident, $forced:ident, $present:ident, $needed:ident) => {{
        let eligible = !$fired && ($forced || $present >= $needed);
        if eligible && !$forced {
            assert!($present >= $needed);
        }
        eligible
    }};
}

macro_rules! workflow_can_start {
    ($admitted:ident, $held:ident, $killed:ident, $finished:ident) => {{
        let startable = $admitted && $held && !$killed && !$finished;
        if startable {
            assert!(can_route($killed, $finished));
        }
        startable
    }};
}

macro_rules! workflow_can_route {
    ($killed:ident, $finished:ident) => {{
        let routable = !$killed && !$finished;
        if routable {
            assert!(!$killed);
            assert!(!$finished);
        }
        routable
    }};
}

macro_rules! workflow_within_budget {
    ($count:ident, $max:ident) => {{
        let within = $count < $max;
        if within {
            assert!($max > 0);
            assert!($count < u32::MAX);
        }
        within
    }};
}
