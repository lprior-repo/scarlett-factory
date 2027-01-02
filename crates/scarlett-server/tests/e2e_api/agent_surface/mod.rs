mod agent_reads;
mod auth_surface;
mod controller_reads;
mod discovery;
mod mcp_surface;

use crate::e2e_support::Call;

pub(crate) fn expect(call: &Call, status: u16, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.status == status,
        "{what}: expected {status}, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

pub(crate) fn json_field<'a>(call: &'a Call, pointer: &str, what: &str) -> anyhow::Result<&'a serde_json::Value> {
    let value = call.json.pointer(pointer).ok_or_else(|| {
        anyhow::anyhow!("{what}: missing {pointer} in {}", call.text)
    })?;
    Ok(value)
}
