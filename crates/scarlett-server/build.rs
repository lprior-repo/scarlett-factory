use std::{env, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_else(|| {
        panic!("Cargo did not provide OUT_DIR");
    }));
    for (source, output) in [
        (
            "assets/factory-model-reasoning-registry.yaml",
            "factory-model-reasoning-registry.json",
        ),
        (
            "assets/factory-scarlett-api-schema.yaml",
            "factory-scarlett-api-schema.json",
        ),
        (
            "assets/factory-scarlett-api-scores-registry.yaml",
            "factory-scarlett-api-scores-registry.json",
        ),
        (
            "assets/factory-scarlett-api-providers.snapshot.yaml",
            "factory-scarlett-api-providers.snapshot.json",
        ),
        (
            "assets/factory-scarlett-api-builder-infrastructure.yaml",
            "factory-scarlett-api-builder-infrastructure.json",
        ),
        (
            "assets/factory-scarlett-api-builder-actions.yaml",
            "factory-scarlett-api-builder-actions.json",
        ),
        (
            "assets/factory-scarlett-builder-graphs.yaml",
            "factory-scarlett-builder-graphs.json",
        ),
        ("assets/factory-openapi.yaml", "factory-openapi.json"),
        ("assets/run-api-api.yaml", "run-api-api.json"),
        (
            "assets/provider-registry-test-fixture.yaml",
            "provider-registry-test-fixture.json",
        ),
        (
            "assets/memory-observer-config.yaml",
            "memory-observer-config.json",
        ),
    ] {
        println!("cargo:rerun-if-changed={source}");
        if let Err(error) = scarlett_build_assets::compile_asset(source, out.join(output)) {
            panic!("{error}");
        }
    }
}
