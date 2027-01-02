use std::{env, path::PathBuf};

fn main() -> Result<(), String> {
    let out = match env::var_os("OUT_DIR") {
        Some(out) => PathBuf::from(out),
        None => return Err("Cargo did not provide OUT_DIR".to_owned()),
    };
    for (source, output) in [(
        "assets/factory-provider-registry.yaml",
        "factory-provider-registry.json",
    )] {
        println!("cargo:rerun-if-changed={source}");
        scarlett_build_assets::compile_asset(source, out.join(output))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}
