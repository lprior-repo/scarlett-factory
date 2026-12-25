use super::{is_uuid, json, Client, Method, Res, Session, Value};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Fixture {
    project_id: String,
    workspace_id: String,
    session_id: String,
    thread_id: String,
    resource_id: String,
    explicit_model_id: String,
}

pub(super) fn read_fixture() -> Res<Fixture> {
    let fixture: Fixture = serde_json::from_reader(std::io::stdin().lock())?;
    if !is_uuid(&fixture.project_id)
        || fixture.workspace_id.is_empty()
        || fixture.session_id.is_empty()
        || fixture.thread_id.is_empty()
        || fixture.resource_id.is_empty()
        || fixture.explicit_model_id.is_empty()
        || fixture.workspace_id != fixture.session_id
    {
        return Err("invalid session selector fixture address".into());
    }
    Ok(fixture)
}

fn selected_model(http: &Client, base: &str, fixture: &Fixture) -> Res<Value> {
    let response: Value = http
        .get(format!(
            "{base}/web/config/models?resourceId={}&threadId={}&sessionId={}",
            fixture.resource_id, fixture.thread_id, fixture.session_id
        ))
        .send()?
        .error_for_status()?
        .json()?;
    response
        .get("modelSelection")
        .cloned()
        .ok_or_else(|| "session model catalog omitted the saved selection".into())
}

fn select(s: &Session<'_>, value: &str) -> Res<()> {
    s.click(&format!(
        "//select[@data-testid='session-model-choice']/option[@value={}]",
        super::lit(value)
    ))
}

fn save(s: &Session<'_>, http: &Client, base: &str, fixture: &Fixture, expected: Value) -> Res<()> {
    s.click("//button[@data-testid='session-model-save' and not(@disabled)]")?;
    s.find(
        "//p[@data-testid='session-model-saved' and normalize-space(.)='Session model saved.']",
    )?;
    super::until("saved session model", || {
        Ok((selected_model(http, base, fixture)? == expected).then_some(()))
    })?;
    Ok(())
}

fn assert_value(s: &Session<'_>, expected: &str) -> Res<()> {
    let id = s.find_css("[data-testid='session-model-choice']")?;
    let value = s.cmd(Method::GET, &format!("/element/{id}/property/value"), None)?;
    if value.as_str() != Some(expected) {
        return Err(
            format!("session model selector value was {value}, expected {expected:?}").into(),
        );
    }
    Ok(())
}

pub(super) fn verify(http: &Client, s: &Session<'_>, base: &str, fixture: &Fixture) -> Res<()> {
    let route = format!(
        "{base}/factories/{}/workspaces/{}/threads/{}",
        fixture.project_id, fixture.workspace_id, fixture.thread_id
    );
    s.navigate(&route)?;
    s.find("//select[@data-testid='session-model-choice']/option[@value='pack:deep']")?;
    s.find("//select[@data-testid='session-model-choice']/option[@value='default' and normalize-space(.)='Factory default']")?;
    s.find("//select[@data-testid='session-model-choice']/option[@value='pack:fast' and normalize-space(.)='Pack: Fast']")?;
    s.find("//select[@data-testid='session-model-choice']/option[@value='pack:deep' and normalize-space(.)='Pack: Deep']")?;
    s.find(&format!(
        "//select[@data-testid='session-model-choice']/option[@value={}]",
        super::lit(&format!("model:{}", fixture.explicit_model_id))
    ))?;
    assert_value(s, "pack:deep")?;
    if selected_model(http, base, fixture)? != json!({"kind":"pack","packId":"deep"}) {
        return Err("session selector did not start on the saved Deep pack".into());
    }

    select(s, "default")?;
    save(
        s,
        http,
        base,
        fixture,
        json!({"kind":"pack","packId":"fast"}),
    )?;

    let explicit = format!("model:{}", fixture.explicit_model_id);
    select(s, &explicit)?;
    save(s, http, base, fixture, json!({"kind":"model"}))?;

    select(s, "pack:fast")?;
    save(
        s,
        http,
        base,
        fixture,
        json!({"kind":"pack","packId":"fast"}),
    )?;
    s.navigate(&route)?;
    s.find("//select[@data-testid='session-model-choice']/option[@value='pack:deep']")?;
    assert_value(s, "pack:fast")?;
    super::until("Fast pack after reload", || {
        Ok(
            (selected_model(http, base, fixture)? == json!({"kind":"pack","packId":"fast"}))
                .then_some(()),
        )
    })?;

    s.block_request("*/web/config/session-model")?;
    select(s, "pack:deep")?;
    s.click("//button[@data-testid='session-model-save' and not(@disabled)]")?;
    s.find("//p[@role='alert' and @data-testid='session-model-error']")?;
    assert_value(s, "pack:deep")?;
    if selected_model(http, base, fixture)? != json!({"kind":"pack","packId":"fast"}) {
        return Err("failed session model save changed the persisted selection".into());
    }

    s.clear_blocked_requests()?;
    save(
        s,
        http,
        base,
        fixture,
        json!({"kind":"pack","packId":"deep"}),
    )?;
    s.navigate(&route)?;
    s.find("//select[@data-testid='session-model-choice']/option[@value='pack:deep']")?;
    assert_value(s, "pack:deep")?;
    if !s.browser_errors()?.is_empty() {
        return Err("uncaught browser error during session model selection".into());
    }
    println!("PASS: session model default, explicit and named choices, failed save recovery, and reload persistence");
    Ok(())
}
