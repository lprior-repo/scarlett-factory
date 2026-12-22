pub mod js;
pub mod port;
pub mod wire;

pub fn applied_sandbox_env(sandbox: String) -> Result<String, String> {
    let sandbox = js::from_json(&sandbox)?;
    let out = port::applied_sandbox_env(sandbox)?;
    js::to_json(&out)
}

pub fn mask_sandbox_env_values(text: String, env: String) -> Result<String, String> {
    let env = js::from_json(&env)?;
    port::mask_sandbox_env_values(text, env)
}
