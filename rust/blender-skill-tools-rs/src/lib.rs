//! Native helpers for the Blender Factory skills. Rust owns arguments, validation and judgement;
//! the `bpy` work runs inside headless Blender as generated programs (see [`bpy`]).

pub mod addon;
pub mod bake_action;
pub mod bind;
pub mod bpy;
pub mod env;
pub mod garment;
pub mod kit;
pub mod loop_check;
pub mod pyrepr;
pub mod qa;
pub mod retarget;
pub mod review;
pub mod rig_check;
pub mod rigify_build;
pub mod runner;
pub mod scatter;
pub mod stress_poses;
pub mod terrain;

/// Round to `n` decimal places (for compact report numbers).
pub fn round_to(x: f64, n: i32) -> f64 {
    let f = 10f64.powi(n);
    (x * f).round() / f
}

#[cfg(test)]
mod tests {
    use super::round_to;

    #[test]
    fn round_to_keeps_requested_decimals() {
        assert_eq!(round_to(1.23456, 2), 1.23);
        assert_eq!(round_to(-0.00049, 3), -0.0);
    }
}
