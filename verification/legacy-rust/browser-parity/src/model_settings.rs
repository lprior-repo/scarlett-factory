use super::{button, field, json, until, Client, Method, Res, Session, Value};

fn check_thinking(s: &Session<'_>, row: usize, expected: &str) -> Res<()> {
    let id = s.find(&field(&format!("Thinking level {row}")))?;
    let actual = s.cmd(Method::GET, &format!("/element/{id}/property/value"), None)?;
    if actual != expected {
        return Err(format!("thinking level {row}: expected {expected:?}, got {actual}").into());
    }
    Ok(())
}

fn read_model_settings(http: &Client, base: &str, project: &str) -> Res<Value> {
    let response: Value = http
        .get(format!("{base}/web/factory/projects/{project}"))
        .send()?
        .error_for_status()?
        .json()?;
    response
        .get("project")
        .cloned()
        .ok_or_else(|| "missing project".into())
}

pub(super) fn verify_model_packs(
    http: &Client,
    s: &Session<'_>,
    base: &str,
    project: &str,
) -> Res<()> {
    s.find("//h1[@id='settings-models']")?;
    let before = read_model_settings(http, base, project)?;
    s.click(&button("New pack"))?;
    check_thinking(s, 1, "medium")?;
    s.fill(&field("Pack name"), "  Fixture first  ")?;
    s.fill(&field("Model ID 1"), "parity/first")?;
    s.click(&button("Add model"))?;
    s.fill(&field("Model ID 2"), "parity/first")?;
    s.wait_text("A pack cannot list the same model twice")?;
    s.find(&format!("{}[@disabled]", button("Save pack")))?;
    s.fill(&field("Model ID 2"), "parity/second")?;
    s.click(&format!(
        "{}//option[@value='high']",
        field("Thinking level 2")
    ))?;
    s.click("//button[@aria-label='Move model 2 earlier']")?;
    check_thinking(s, 1, "high")?;
    check_thinking(s, 2, "medium")?;
    s.block_request(&format!("*/web/factory/projects/{project}"))?;
    s.click(&button("Save pack"))?;
    s.find("//*[@id='factory-defaults']//p[@role='alert']")?;
    s.find(&format!("{}[not(@disabled)]", button("Save pack")))?;
    for (label, expected) in [
        ("Pack name", "  Fixture first  "),
        ("Model ID 1", "parity/second"),
        ("Model ID 2", "parity/first"),
    ] {
        let id = s.find(&field(label))?;
        let actual = s.cmd(Method::GET, &format!("/element/{id}/property/value"), None)?;
        if actual != expected {
            return Err(format!("{label} changed after failed save: {actual}").into());
        }
    }
    check_thinking(s, 1, "high")?;
    check_thinking(s, 2, "medium")?;
    if read_model_settings(http, base, project)? != before {
        return Err("failed pack save changed persisted factory settings".into());
    }
    s.clear_blocked_requests()?;
    s.click(&button("Save pack"))?;
    s.find("//button[@aria-label='Edit Fixture first']")?;
    if s.count("//*[@id='factory-defaults']//p[@role='alert']")? != 0 {
        return Err("pack save error remained after successful retry".into());
    }
    let saved = read_model_settings(http, base, project)?;
    let first = saved["modelPacks"]
        .as_array()
        .and_then(|packs| packs.iter().find(|pack| pack["name"] == "Fixture first"))
        .ok_or("new model pack not persisted")?;
    if first["models"]
        != json!([
            {"modelId":"parity/second","thinkingLevel":"high"},
            {"modelId":"parity/first","thinkingLevel":"medium"},
        ])
    {
        return Err(format!("pack model order or thinking level not saved: {first}").into());
    }
    s.navigate(&format!("{base}/dioxus/factories/{project}/settings/models"))?;
    s.click("//button[@aria-label='Edit Fixture first']")?;
    check_thinking(s, 1, "high")?;
    check_thinking(s, 2, "medium")?;
    s.click(&button("Cancel"))?;
    verify_model_pack_removal(http, s, base, project, &saved)
}

fn verify_model_pack_removal(
    http: &Client,
    s: &Session<'_>,
    base: &str,
    project: &str,
    before: &Value,
) -> Res<()> {
    s.click(&button("New pack"))?;
    s.fill(&field("Pack name"), "fixture FIRST")?;
    s.wait_text("Another pack already has this name")?;
    s.fill(&field("Pack name"), "Fixture second")?;
    s.fill(&field("Model ID 1"), "parity/third")?;
    s.click(&button("Save pack"))?;
    s.click("//button[@aria-label='Edit Fixture second']")?;
    s.fill(&field("Pack name"), "Renamed pack")?;
    s.click(&button("Save pack"))?;
    s.find("//button[@aria-label='Remove Renamed pack']")?;
    s.click("//label[strong[normalize-space(.)='Renamed pack']]")?;
    s.click(&button("Save default pack"))?;
    s.find("//dt[normalize-space(.)='Default pack']/following-sibling::dd[1][normalize-space(.)='Renamed pack']")?;
    s.navigate(&format!("{base}/dioxus/factories/{project}/settings/models"))?;
    s.find("//dt[normalize-space(.)='Default pack']/following-sibling::dd[1][normalize-space(.)='Renamed pack']")?;
    s.click("//button[@aria-label='Remove Renamed pack']")?;
    s.click("//section[@aria-label='Confirm removing Renamed pack']//button[normalize-space(.)='Cancel']")?;
    s.find("//button[@aria-label='Remove Renamed pack']")?;
    s.click("//button[@aria-label='Remove Renamed pack']")?;
    s.click(&button("Remove pack"))?;
    until("default pack after deletion", || {
        let saved = read_model_settings(http, base, project)?;
        Ok((saved["modelPacks"] == before["modelPacks"]
            && saved["defaultModelPackId"] == saved["modelPacks"][0]["id"])
            .then_some(()))
    })?;

    let scope = if before["modelScope"] == "hybrid" {
        "factory"
    } else {
        "hybrid"
    };
    let scope_field = field("Scope");
    s.click(&format!(
        "{scope_field}[not(@disabled)]//option[@value='{scope}']"
    ))?;
    s.click(&format!("{}[not(@disabled)]", button("Save model scope")))?;
    until("model scope save", || {
        let saved = read_model_settings(http, base, project)?;
        Ok((saved["modelScope"] == scope).then_some(()))
    })?;
    Ok(())
}

pub(super) fn verify_personal_packs(
    http: &Client,
    s: &Session<'_>,
    base: &str,
    project: &str,
) -> Res<()> {
    let factory_before = read_model_settings(http, base, project)?;
    s.click(&button("Personal defaults"))?;
    s.wait_text("You have no model packs.")?;
    s.find("//*[@id='personal-defaults']//code[normalize-space(.)='alpha-oracle/omega']")?;

    for (name, model) in [
        ("My fast pack", "alpha-oracle/alpha"),
        ("My deep pack", "alpha-oracle/omega"),
    ] {
        s.click(&button("New pack"))?;
        s.fill(&field("Pack name"), name)?;
        s.fill(&field("Model ID 1"), model)?;
        s.click(&button("Save pack"))?;
        s.find(&format!("//button[@aria-label='Edit {name}']"))?;
    }
    s.click("//label[strong[normalize-space(.)='My deep pack']]")?;
    s.click(&button("Save default pack"))?;
    let default = "//*[@id='personal-defaults']//dt[.='Default pack']/following-sibling::dd[1][.='My deep pack']";
    s.find(default)?;
    let prefs = || -> Res<Value> {
        Ok(http
            .get(format!("{base}/web/config/default-model"))
            .send()?
            .error_for_status()?
            .json()?)
    };
    let saved = prefs()?;
    if saved["modelId"] != "alpha-oracle/omega"
        || saved["thinkingLevel"] != "medium"
        || saved["defaultModelPackId"] != saved["modelPacks"][1]["id"]
    {
        return Err(format!("Wrong personal default after switching packs: {saved}").into());
    }

    s.navigate(&format!("{base}/dioxus/factories/{project}/settings/models"))?;
    s.click(&button("Personal defaults"))?;
    s.find(default)?;
    for name in ["My deep pack", "My fast pack"] {
        s.click(&format!("//button[@aria-label='Remove {name}']"))?;
        s.click(&button("Remove pack"))?;
        until(name, || {
            Ok((s.count(&format!("//button[@aria-label='Edit {name}']"))? == 0).then_some(()))
        })?;
    }
    s.wait_text("You have no model packs.")?;
    if prefs()?
        != json!({"modelId":null,"thinkingLevel":null,"modelPacks":[],"defaultModelPackId":null})
        || read_model_settings(http, base, project)? != factory_before
    {
        return Err("Clearing personal defaults did not leave the Factory untouched".into());
    }
    s.click(&button("Factory defaults"))?;
    s.find("//select[@id='settings-model-scope']")?;
    Ok(())
}
