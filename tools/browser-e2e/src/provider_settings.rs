use super::{button, field, json, until, Client, Res, Session, Value};
use base64::Engine as _;
use reqwest::Method;

const SETTINGS: &str = "/web/config/custom-providers";
const NAME: &str = "Parity Shared Endpoint";
const API_KEY: &str = "synthetic-secret-key";
const HEADER_SECRET: &str = "synthetic-header-secret";
const SUCCESS_URL: &str = "http://127.0.0.1:43932/success";
const EDITED_URL: &str = "http://127.0.0.1:43932/cas";
const FAILURE_URL: &str = "http://127.0.0.1:43932/json-error";
const SECTION: &str = "//*[@aria-label='Custom endpoints']";
const BUILT_IN_SECTION: &str = "//*[@aria-label='Built-in providers']";
const DIALOG: &str = "//dialog[@aria-labelledby='custom-endpoint-title' and @open]";

fn provider(http: &Client, base: &str, scope: &str) -> Res<Option<Value>> {
    let mut response = http
        .get(format!("{base}{SETTINGS}"))
        .send()?
        .error_for_status()?
        .json::<Value>()?;
    Ok(response["providers"]
        .as_array_mut()
        .ok_or("custom provider response has no providers array")?
        .iter_mut()
        .find(|item| item["name"] == NAME && item["scope"] == scope)
        .map(Value::take))
}

fn required_provider(http: &Client, base: &str, scope: &str) -> Res<Value> {
    provider(http, base, scope)?.ok_or_else(|| format!("missing {scope} endpoint {NAME}").into())
}

fn row() -> String {
    format!("{SECTION}//li[./h3[normalize-space(.)='{NAME}']]")
}

fn open_scope(s: &Session<'_>, label: &str) -> Res<()> {
    s.click(&button(label))?;
    s.find(SECTION)?;
    Ok(())
}

fn assert_disconnected_builtins(s: &Session<'_>) -> Res<()> {
    s.find(&format!(
        "{BUILT_IN_SECTION}/p[normalize-space(.)='No built-in providers connected.']"
    ))?;
    if s.count(&format!("{BUILT_IN_SECTION}//li"))? != 0 {
        return Err("disconnected providers or custom endpoints appeared as built-ins".into());
    }
    Ok(())
}

fn add_dialog(s: &Session<'_>, url: &str) -> Res<()> {
    s.click(&format!(
        "{SECTION}{}[not(@disabled)]",
        button("Add custom endpoint")
    ))?;
    s.find(DIALOG)?;
    s.fill(&field("Name"), NAME)?;
    s.fill(&field("Base URL"), url)?;
    s.fill(&field("API key"), API_KEY)?;
    s.click(&format!(
        "{}//option[@value='x-api-key']",
        field("Auth scheme")
    ))?;
    Ok(())
}

fn capture_editor(s: &Session<'_>) -> Res<()> {
    let image = s.cmd(Method::GET, "/screenshot", None)?;
    let png = base64::engine::general_purpose::STANDARD.decode(
        image
            .as_str()
            .ok_or("Chromium did not return a screenshot")?,
    )?;
    std::fs::write("native-provider-settings.png", png)?;
    Ok(())
}

fn check_draft(s: &Session<'_>) -> Res<()> {
    s.click(&button("Test"))?;
    let listing = format!("{DIALOG}//p[@role='status'][starts-with(., '2 models found in ')]");
    s.find(&listing)?;
    s.find(&button("Add alpha"))?;
    s.fill(&field("Base URL"), EDITED_URL)?;
    s.wait_text("The settings changed after the last test. Test again to check them.")?;
    if s.count(&button("Add alpha"))? != 0 {
        return Err("a changed URL still offers models from the outdated listing".into());
    }
    s.fill(&field("Base URL"), SUCCESS_URL)?;
    s.click(&button("Test"))?;
    s.find(&listing)?;
    s.click(&button("Add alpha"))?;
    s.click(&button("Add beta"))?;
    s.click(&format!(
        "{}//option[@value='alpha']",
        field("Model to test")
    ))?;
    s.click(&button("Send test message"))?;
    s.find(&format!(
        "{DIALOG}//*[@role='status'][contains(., 'alpha replied in')]//pre[.='yes']"
    ))?;
    capture_editor(s)
}

fn assert_secret_provider(item: &Value, url: &str) -> Res<()> {
    if item["url"] != url
        || item["scope"] != "org"
        || item["models"] != json!(["manual-model", "alpha", "beta"])
        || item["authScheme"] != "x-api-key"
        || item["hasApiKey"] != true
        || item.get("apiKey").is_some()
        || item.to_string().contains(API_KEY)
        || item.to_string().contains(HEADER_SECRET)
        || item["headers"] != json!([{"name":"X-Fixture-Secret","secret":true}])
        || item["lastCheck"]["ok"] != true
        || item["lastCheck"]["at"].as_str().is_none()
    {
        return Err(
            format!("wrong persisted scope, check, models or secret metadata: {item}").into(),
        );
    }
    Ok(())
}

fn make_success_provider(s: &Session<'_>, http: &Client, base: &str) -> Res<()> {
    add_dialog(s, SUCCESS_URL)?;
    s.click(&button("Add header"))?;
    s.fill(&field("Header 1 name"), "X-Fixture-Secret")?;
    s.fill(&field("Header 1 value"), HEADER_SECRET)?;
    s.find(&format!("{}[@type='password']", field("Header 1 value")))?;
    s.fill(&field("Models"), "manual-model")?;
    check_draft(s)?;
    s.click(&button("Test & save"))?;
    s.find(&format!("{}//p[normalize-space(.)='3 models']", row()))?;
    assert_secret_provider(&required_provider(http, base, "org")?, SUCCESS_URL)
}

fn edit_endpoint(s: &Session<'_>, url: &str, has_header: bool) -> Res<()> {
    s.click(&format!("{}{}[not(@disabled)]", row(), button("Edit")))?;
    s.find(DIALOG)?;
    let key = s.find_css("#provider-key")?;
    let header = if s.count_css("#header-0-value")? == 0 {
        None
    } else {
        Some(s.find_css("#header-0-value")?)
    };
    let blank = |id: Option<String>| -> Res<Option<String>> {
        match id {
            Some(id) => {
                let value = s.cmd(Method::GET, &format!("/element/{id}/property/value"), None)?;
                Ok(Some(
                    value
                        .as_str()
                        .ok_or("provider secret field value missing")?
                        .to_owned(),
                ))
            }
            None => Ok(None),
        }
    };
    let blanks = json!([blank(Some(key))?, blank(header)?]);
    if blanks != json!(["", has_header.then_some("")]) {
        return Err("edit form exposed saved secret values instead of blank secret fields".into());
    }
    s.fill(&field("Base URL"), url)?;
    s.click(&button("Test & save"))?;
    s.find(&format!("{}//p[normalize-space(.)='{url}']", row()))?;
    Ok(())
}

fn make_failure_provider(s: &Session<'_>, http: &Client, base: &str) -> Res<String> {
    add_dialog(s, FAILURE_URL)?;
    s.fill(&field("Models"), "failed-model")?;
    s.click(&button("Test & save"))?;
    s.wait_text("denied [redacted]; detail stays local")?;
    if s.count(&format!("{DIALOG}//*[contains(., '{API_KEY}')]"))? != 0 {
        return Err("failed checked-save detail disclosed the configured API key".into());
    }
    if provider(http, base, "user")?.is_some() {
        return Err("failed checked save persisted before Save anyway".into());
    }
    s.click(&button("Save anyway"))?;
    s.find(&format!("{}//p[normalize-space(.)='Not verified']", row()))?;
    let saved = required_provider(http, base, "user")?;
    if saved["lastCheck"].is_object()
        || saved["url"] != FAILURE_URL
        || saved["scope"] != "user"
        || saved["models"] != json!(["failed-model"])
        || saved["hasApiKey"] != true
        || saved.to_string().contains(API_KEY)
    {
        return Err(
            format!("Save anyway did not save a redacted, unverified provider: {saved}").into(),
        );
    }
    let id = saved["id"].as_str().ok_or("saved endpoint missing id")?;
    let model = format!("//code[normalize-space(.)='{id}/failed-model']");
    s.find(&model)?;
    Ok(model)
}

fn saved_failure_check(s: &Session<'_>, http: &Client, base: &str) -> Res<()> {
    s.click(&format!(
        "{}{}[not(@disabled)]",
        row(),
        button("Test connection")
    ))?;
    s.find(&format!("{}//p[normalize-space(.)='Check failed']", row()))?;
    let checked = required_provider(http, base, "user")?;
    if checked["lastCheck"]["ok"] != false
        || checked["lastCheck"]["message"].as_str().is_none()
        || checked.to_string().contains(API_KEY)
    {
        return Err(format!("failed connection check was not recorded safely: {checked}").into());
    }
    Ok(())
}

fn recover_saved_failure(s: &Session<'_>, http: &Client, base: &str) -> Res<()> {
    let target = row();
    let before = required_provider(http, base, "user")?;
    edit_endpoint(s, SUCCESS_URL, false)?;
    let mut last = before["lastCheck"]["at"].clone();
    for retry in [false, true] {
        if retry {
            s.click(&format!(
                "{target}{}[not(@disabled)]",
                button("Test connection")
            ))?;
        }
        let item = until("new connection check", || {
            let item = required_provider(http, base, "user")?;
            Ok((item["lastCheck"]["at"] != last).then_some(item))
        })?;
        if item["id"] != before["id"]
            || item["url"] != SUCCESS_URL
            || item["models"] != json!(["failed-model"])
            || item["hasApiKey"] != true
            || item.get("apiKey").is_some()
            || item["lastCheck"]["ok"] != true
            || item["lastCheck"]["at"].as_str().is_none()
            || item.to_string().contains(API_KEY)
            || item.to_string().contains(HEADER_SECRET)
        {
            return Err(
                "recovered endpoint changed identity, exposed secrets or failed a check".into(),
            );
        }
        last = item["lastCheck"]["at"].clone();
        s.find(&format!("{target}//p[normalize-space(.)='1 model']"))?;
    }
    let exposed =
        format!("{target}//*[contains(., '{API_KEY}') or contains(., '{HEADER_SECRET}')]");
    if s.count(&exposed)? != 0 {
        return Err("successful recovery exposed a saved credential in the provider row".into());
    }
    Ok(())
}

fn remove_provider(
    s: &Session<'_>,
    http: &Client,
    base: &str,
    scope: &str,
    survivor: &str,
) -> Res<()> {
    let before = provider(http, base, survivor)?;
    let target = row();
    s.click(&format!("{target}{}[not(@disabled)]", button("Remove")))?;
    let confirm = "//*[@aria-label='Confirm endpoint removal']";
    s.find(&format!("{confirm}/p[normalize-space(.)='Remove {NAME}?']"))?;
    s.click(&format!("{confirm}{}", button("Remove endpoint")))?;
    until("provider removal", || {
        Ok((s.count(&target)? == 0).then_some(()))
    })?;
    if provider(http, base, scope)?.is_some() || provider(http, base, survivor)? != before {
        return Err(format!(
            "removing the {scope} endpoint changed the {survivor} scope or did not persist"
        )
        .into());
    }
    Ok(())
}

pub(super) fn verify_providers(
    http: &Client,
    s: &Session<'_>,
    base: &str,
    project: &str,
) -> Res<()> {
    s.navigate(&format!("{base}/factories/{project}/settings/models"))?;
    super::verify_wasm(http, s, base)?;
    s.find("//h1[@id='settings-models']")?;
    assert_disconnected_builtins(s)?;
    make_success_provider(s, http, base)?;
    edit_endpoint(s, EDITED_URL, true)?;
    assert_secret_provider(&required_provider(http, base, "org")?, EDITED_URL)?;
    assert_disconnected_builtins(s)?;
    open_scope(s, "Personal defaults")?;
    s.check_narrow_layout()?;
    s.viewport(390, 844)?;
    assert_disconnected_builtins(s)?;
    let model = make_failure_provider(s, http, base)?;
    saved_failure_check(s, http, base)?;
    s.viewport(320, 640)?;
    recover_saved_failure(s, http, base)?;
    s.navigate(&format!("{base}/factories/{project}/settings/models"))?;
    s.find("//h1[@id='settings-models']")?;
    open_scope(s, "Personal defaults")?;
    s.find(&format!("{}//p[normalize-space(.)='1 model']", row()))?;
    s.find(&model)?;
    s.check_narrow_layout()?;
    remove_provider(s, http, base, "user", "org")?;
    until(
        "removed endpoint no longer offered by the pack picker",
        || Ok((s.count(&model)? == 0).then_some(())),
    )?;
    open_scope(s, "Factory defaults")?;
    assert_disconnected_builtins(s)?;
    remove_provider(s, http, base, "org", "user")?;
    let errors = s.browser_errors()?;
    if !errors.is_empty() {
        return Err(format!("page errors: {errors:?}").into());
    }
    println!("PASS: native custom endpoint settings, draft listing and reply, checked save, secret preservation, failure recovery, scoped removal, and catalog refresh");
    Ok(())
}
