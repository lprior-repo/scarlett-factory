use std::{env, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_else(|| {
        panic!("Cargo did not provide OUT_DIR");
    }));
    for (source, output) in [(
        "assets/factory-provider-registry.yaml",
        "factory-provider-registry.json",
    )] {
        println!("cargo:rerun-if-changed={source}");
        if let Err(error) = scarlett_build_assets::compile_asset(source, out.join(output)) {
            panic!("{error}");
        }
    }
}
