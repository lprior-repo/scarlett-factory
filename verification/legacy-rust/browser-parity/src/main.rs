mod model_settings;
mod provider_settings;
mod session_selector;

use base64::Engine as _;
use reqwest::blocking::Client;
use reqwest::header::CONTENT_TYPE;
use reqwest::Method;
use serde_json::{json, Value};
use std::error::Error;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

type Res<T> = Result<T, Box<dyn Error>>;

const DATABASE: &str = "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity";
mod fixtures {
    pub mod transcript;
}

const TRANSCRIPTS: &str = fixtures::transcript::SQL;
const CHROMEDRIVER: &str = "/usr/bin/chromedriver";
const CHROMIUM: &str = "/usr/bin/chromium";
const ELEMENT_KEY: &str = "element-6066-11e4-a52e-4f735466cecf";
const WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(100);
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const TOOL_DECISION_TOOLS: [&str; 6] = [
    "factory_read_file",
    "factory_apply_patch",
    "run_cargo_test",
    "run_cargo_check",
    "factory_report_outcome",
    "factory_publish",
];

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ToolDecisionFixture {
    project: String,
    session: String,
    thread: String,
    tool_call_id: String,
    tool_name: String,
    args: Value,
    approved: bool,
}

fn guard() -> Res<(u16, Option<String>)> {
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB")
        .ok()
        .as_deref()
        != Some("yes")
    {
        return Err("requires SCARLETT_PARITY_DISPOSABLE_DB=yes (isolated parity lab)".into());
    }
    if std::env::var("DATABASE_URL").ok().as_deref() != Some(DATABASE) {
        return Err("requires the disposable parity DATABASE_URL".into());
    }
    let mut args = std::env::args().skip(1);
    let port: u16 = args
        .next()
        .ok_or("supply the isolated HTTP port")?
        .parse()
        .map_err(|e| format!("invalid port: {e}"))?;
    if port < 1024 {
        return Err("port must be >= 1024".into());
    }
    Ok((port, args.next()))
}

struct ChromeDriver {
    child: Child,
    url: String,
}

impl Drop for ChromeDriver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_chromedriver(http: &Client) -> Res<ChromeDriver> {
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let child = Command::new(CHROMEDRIVER)
        .arg(format!("--port={port}"))
        .arg("--allowed-ips=127.0.0.1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    let driver = ChromeDriver {
        child,
        url: format!("http://127.0.0.1:{port}"),
    };
    until("chromedriver status", || {
        let ok = http
            .get(format!("{}/status", driver.url))
            .send()
            .map(|r| r.status().is_success())
            .unwrap_or(false);
        Ok(ok.then_some(()))
    })?;
    Ok(driver)
}

fn until<T>(what: &str, mut probe: impl FnMut() -> Res<Option<T>>) -> Res<T> {
    let deadline = Instant::now() + WAIT;
    let mut last = String::new();
    loop {
        match probe() {
            Ok(Some(v)) => return Ok(v),
            Ok(None) => {}
            Err(e) => last = e.to_string(),
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {what}: {last}").into());
        }
        sleep(POLL);
    }
}

fn read_tool_decision_fixture() -> Res<ToolDecisionFixture> {
    let fixture: ToolDecisionFixture = serde_json::from_reader(std::io::stdin().lock())?;
    if fixture.tool_call_id.is_empty()
        || fixture.tool_call_id.contains('\'')
        || !fixture.args.is_object()
    {
        return Err("invalid tool call fixture".into());
    }
    if !is_uuid(&fixture.project) || !is_uuid(&fixture.session) || !is_uuid(&fixture.thread) {
        return Err("tool decision fixture requires UUID project, session, and thread ids".into());
    }
    if !TOOL_DECISION_TOOLS.contains(&fixture.tool_name.as_str()) {
        return Err("tool decision fixture tool is not allowed".into());
    }
    Ok(fixture)
}

fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && [8, 13, 18, 23]
            .into_iter()
            .all(|index| bytes[index] == b'-')
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| [8, 13, 18, 23].contains(&index) || byte.is_ascii_hexdigit())
}

fn check_stale_selection(
    s: &Session<'_>,
    table: &str,
    id: &str,
    action: &str,
    error: &str,
) -> Res<()> {
    let replacement = "e1000000-0000-4000-8000-0000000000ee";
    let replace = |from: &str, to: &str| {
        load_fixture(&format!("UPDATE {table} SET id='{to}' WHERE id='{from}'"))
    };
    replace(id, replacement)?;
    let stale = s.click(action).and_then(|_| {
        s.find(&format!(
            "{action}/ancestor::section[1]//p[@role='alert' and .='{error}']"
        ))
    });
    replace(replacement, id)?;
    stale?;
    s.find(action)?;
    Ok(())
}

fn verify_github_discovery(s: &Session<'_>, base: &str) -> Res<()> {
    let project: String = serde_json::from_reader(std::io::stdin().lock())?;
    if !is_uuid(&project) {
        return Err("invalid GitHub project fixture".into());
    }
    s.navigate(&format!("{base}/factories/{project}/settings/repositories"))?;
    s.wait_text("No source control installations are available to this factory.")?;
    s.click(&button("Load GitHub repositories"))?;
    s.find("//select[@id='source-control-installation']/option[.='octo (github)']")?;
    s.click(&button("Connect installation"))?;
    s.find("//button[@data-source-control-link='99']")?;
    s.block_request("*/web/github/repos")?;
    s.click(&button("Load GitHub repositories"))?;
    s.find("//section[@aria-labelledby='settings-source-control-repositories']//p[@role='alert']")?;
    s.find("//p[.='No repositories are available for this installation.']")?;
    if s.count("//button[@data-source-control-link]")? != 0 {
        return Err("failed refresh left stale remote repositories linkable".into());
    }
    s.clear_blocked_requests()?;
    s.click(&button("Load GitHub repositories"))?;
    let option = "//select[@id='source-control-repository']/option[.='octo/repo']";
    s.click("//select[@id='source-control-repository']/option[.='octo/second']")?;
    s.click("//button[@data-source-control-link='101']")?;
    s.wait_text("Source-control repository not found (404)")?;
    s.click(option)?;
    s.click("//button[@data-source-control-link='99']")?;
    let active = "//li[@data-membership='Active'][.//strong='octo/repo']";
    s.find(active)?;
    s.find("//code[@data-source-control-link-id]")?;
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    s.find(active)?;
    s.click(&button("Load GitHub repositories"))?;
    s.find("//select[@id='source-control-repository']/option[.='octo/second']")?;
    s.click(option)?;
    s.find("//code[@data-source-control-link-id]")?;
    if s.count(option)? != 1 || s.count("//button[@data-source-control-link='99']")? != 0 {
        return Err("GitHub refresh offered an already linked repository twice".into());
    }
    s.check_narrow_layout()?;
    println!(
        "PASS: discovered the GitHub account and paged repositories, linked, reloaded and deduplicated"
    );
    Ok(())
}

fn verify_gitlab_discovery(s: &Session<'_>, base: &str) -> Res<()> {
    let project: String = serde_json::from_reader(std::io::stdin().lock())?;
    if !is_uuid(&project) {
        return Err("invalid GitLab project fixture".into());
    }
    s.navigate(&format!("{base}/factories/{project}/settings/repositories"))?;
    s.wait_text("No source control installations are available to this factory.")?;
    let load = "//*[@data-gitlab-discovery-load]";
    s.click(load)?;
    let projects = "//select[@id='gitlab-project-discovery']/option";
    s.find(&format!("{projects}[contains(.,'gitlab-local/zeta')]"))?;
    s.find(&format!("{projects}[contains(.,'gitlab-local/empty')]"))?;
    s.click(&format!("{projects}[contains(.,'gitlab-local/zeta')]"))?;
    let register = "//*[@data-gitlab-project-register]";
    s.find(register)?;
    if s.count("//*[@data-gitlab-registration]")? != 0
        || s.count("//select[@id='source-control-installation']/option[contains(.,'(gitlab)')]")?
            != 0
    {
        return Err("GitLab discovery registered a project before explicit confirmation".into());
    }
    let alert =
        "//section[@aria-labelledby='settings-source-control-repositories']//p[@role='alert']";
    s.block_request("*/web/gitlab/projects")?;
    s.click(load)?;
    s.find(alert)?;
    if s.count(register)? != 0 || s.count(projects)? != 0 {
        return Err("failed discovery left stale GitLab projects available".into());
    }
    s.clear_blocked_requests()?;
    s.click(load)?;
    s.click(&format!("{projects}[contains(.,'gitlab-local/zeta')]"))?;
    s.block_request("*/web/gitlab/projects/registration")?;
    s.click(register)?;
    s.find(alert)?;
    if s.count("//button[@data-source-control-connect]")? != 0 {
        return Err("failed GitLab registration offered an installation".into());
    }
    s.clear_blocked_requests()?;
    s.click(register)?;
    let registration = "//*[@data-gitlab-registration]";
    let id = s.find(registration)?;
    let value = s.cmd(
        Method::GET,
        &format!("/element/{id}/attribute/data-gitlab-registration"),
        None,
    )?;
    let installation = value
        .as_str()
        .filter(|id| is_uuid(id))
        .ok_or("missing GitLab installation UUID")?;
    s.click(&format!(
        "//button[@data-source-control-connect={} and not(@disabled)]",
        lit(installation)
    ))?;
    s.find("//*[@data-source-control-connected]")?;
    let link = "//button[@data-source-control-link='9901' and not(@disabled)]";
    s.find(link)?;
    s.block_request("*/web/gitlab/projects/registration")?;
    s.click(&format!("{projects}[contains(.,'gitlab-local/empty')]"))?;
    s.find("//button[@data-source-control-link='9902' and not(@disabled)]")?;
    s.click(&format!("{projects}[contains(.,'gitlab-local/zeta')]"))?;
    s.find(link)?;
    s.check_narrow_layout()?;
    s.click(link)?;
    let active = "//li[@data-membership='Active'][.//strong='gitlab-local/zeta']";
    s.find(active)?;
    s.find("//code[@data-source-control-link-id]")?;
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    s.find(active)?;
    s.click(load)?;
    s.click(&format!("{projects}[contains(.,'gitlab-local/zeta')]"))?;
    s.find(&format!(
        "//*[@data-gitlab-registration={}]",
        lit(installation)
    ))?;
    if s.count(register)? != 0 {
        return Err("GitLab reload offered to register the same installation again".into());
    }
    s.find("//code[@data-source-control-link-id]")?;
    s.check_narrow_layout()?;
    println!("PASS: discovered, registered and linked a GitLab project, then reloaded its link");
    Ok(())
}

fn verify_repository_link(s: &Session<'_>, base: &str) -> Res<()> {
    let [project, installation, repository]: [String; 3] =
        serde_json::from_reader(std::io::stdin().lock())?;
    if ![&project, &installation, &repository]
        .into_iter()
        .all(|id| is_uuid(id))
    {
        return Err("invalid repository fixture identifiers".into());
    }
    s.navigate(&format!("{base}/factories/{project}/settings/repositories"))?;
    s.find(&format!(
        "//select[@id='source-control-installation']/option[@value='{installation}']"
    ))?;
    let connect = format!("//button[@data-source-control-connect='{installation}']");
    check_stale_selection(
        s,
        "source_control_installations",
        &installation,
        &connect,
        "Source-control installation not found (404)",
    )?;
    s.click(&connect)?;
    s.find("//*[@data-source-control-connected]")?;
    let options = "//select[@id='source-control-repository']/option";
    s.click(&format!("{options}[last()]"))?;
    s.find(&format!(
        "//button[@data-source-control-link and @data-source-control-link!='{repository}']"
    ))?;
    s.click(&format!("{options}[@value='{repository}']"))?;
    s.check_narrow_layout()?;
    let link = format!("//button[@data-source-control-link='{repository}']");
    check_stale_selection(
        s,
        "source_control_repositories",
        &repository,
        &link,
        "Source-control repository not found (404)",
    )?;
    s.click(&link)?;
    let active = "//li[@data-membership='Active'][.//strong='local/fixture']";
    s.find(active)?;
    if s.count(
        "//section[@aria-labelledby='settings-source-control-repositories']//p[@role='alert']",
    )? != 0
    {
        return Err("stale repository error persisted after retry".into());
    }
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    s.find(active)?;
    let linked = "//code[@data-source-control-link-id=normalize-space(.) and string-length(.)=36]";
    s.find(linked)?;
    s.click(&format!("{options}[last()]"))?;
    s.find("//button[@data-source-control-link]")?;
    s.click(&format!("{options}[@value='{repository}']"))?;
    s.find(linked)?;
    s.check_narrow_layout()?;
    if s.count("//button[@data-source-control-link or @data-source-control-connect]")? != 0 {
        return Err("linked repository still offers a duplicate action".into());
    }
    println!(
        "PASS: recovered stale installation and repository selections, linked and reloaded membership"
    );
    Ok(())
}

fn verify_run_decision(s: &Session<'_>, base: &str) -> Res<()> {
    let ids: [String; 3] = serde_json::from_reader(std::io::stdin().lock())?;
    if !ids.iter().all(|id| is_uuid(id)) {
        return Err("invalid project, decision or work item identifier".into());
    }
    let [project, decision, item] = ids;
    s.navigate(&format!("{base}/factories/{project}/rules"))?;
    let row = format!("//li[@data-decision='{decision}'][.//span='Work item {item}']");
    s.click(&format!("{row}[@data-status='proposed']//button[.='Run']"))?;
    s.find(&format!("{row}[@data-status!='proposed']"))?;
    let suffix = &item[item.len() - 12..];
    s.find(&format!(
        "//li[@class='session-row'][.//span='factory/{suffix}']/a[contains(@href,'/workspaces/')]"
    ))?;
    println!("PASS: started work item from Rule decisions and saw its workspace without a reload");
    Ok(())
}

fn verify_tool_decision(s: &Session<'_>, base: &str, fixture: &ToolDecisionFixture) -> Res<()> {
    let route = format!(
        "/factories/{}/workspaces/{}/threads/{}",
        fixture.project, fixture.session, fixture.thread
    );
    let id = lit(&fixture.tool_call_id);
    let section = format!(
        "//section[@data-tool-approval and @data-tool-call-id={id} and @data-tool-name={}]",
        lit(&fixture.tool_name)
    );
    let inspect = || -> Res<()> {
        let pre = s.find(&format!("{section}//pre[@data-tool-args]"))?;
        let text = s.cmd(
            Method::GET,
            &format!("/element/{pre}/property/textContent"),
            None,
        )?;
        let args: Value = serde_json::from_str(text.as_str().ok_or("missing tool arguments")?)?;
        if args != fixture.args {
            return Err("displayed arguments differed from the expected call".into());
        }
        Ok(())
    };
    s.navigate(&format!("{base}/factories/{}/work", fixture.project))?;
    s.click(&format!(
        "//li[@class='session-row'][@data-status='waiting']/a[@href='{route}']"
    ))?;
    inspect()?;
    let action = if fixture.approved {
        "Approve once"
    } else {
        "Deny"
    };
    let decide = format!("{section}//button[normalize-space(.)='{action}']");
    let receipt = format!("//p[@data-tool-submitted={id}]");
    let alert = "//main[contains(@class,'session-page')]/p[@role='alert']";
    if fixture.tool_name == "factory_publish" {
        s.block_request("*/tool-approval")?;
        s.click(&decide)?;
        s.find(alert)?;
        if s.count(&receipt)? != 0 || s.count(&format!("{decide}[@disabled]"))? != 0 {
            return Err("blocked decision appeared submitted or could not be retried".into());
        }
        inspect()?;
        s.clear_blocked_requests()?;
        s.cmd(Method::POST, "/refresh", Some(json!({})))?;
        inspect()?;
        s.check_narrow_layout()?;
        if s.count(alert)? != 0 {
            return Err("approval error survived recovery".into());
        }
    }
    s.click(&decide)?;
    if fixture.approved && fixture.tool_name == "factory_read_file" {
        s.find("//section[@data-tool-approval and @data-tool-name='factory_apply_patch']")?;
        if s.count(&receipt)? != 0 {
            return Err("read approval receipt remained beside the pending patch".into());
        }
    } else if let Err(error) = s.find(&receipt) {
        return Err(format!(
            "{error}, pending={}, alerts={}, browser errors={:?}",
            s.count(&section)?,
            s.count(alert)?,
            s.browser_errors()?
        )
        .into());
    }
    if s.count(&section)? != 0 {
        return Err("answered tool is still awaiting approval".into());
    }
    println!("PASS: {} {action}", fixture.tool_name);
    Ok(())
}

fn raw(http: &Client, method: Method, url: &str, body: Option<Value>) -> Res<Value> {
    let mut req = http.request(method.clone(), url);
    if let Some(b) = body {
        req = req.json(&b);
    }
    let resp = req.send()?;
    let status = resp.status();
    let payload: Value = resp.json()?;
    if !status.is_success() {
        return Err(format!(
            "{method} {url} failed with {status}: {}",
            payload["value"]["message"]
        )
        .into());
    }
    Ok(payload["value"].clone())
}

struct Session<'a> {
    http: &'a Client,
    driver: &'a str,
    id: String,
    logs: std::cell::RefCell<Vec<String>>,
}

fn lit(s: &str) -> String {
    assert!(!s.contains('\''), "label must not contain a quote");
    format!("'{s}'")
}

fn field(label: &str) -> String {
    let q = lit(label);
    format!(
        "//*[self::input or self::textarea or self::select][@aria-label={q} or @id=//label[normalize-space(.)={q}]/@for or ancestor::label[normalize-space(.)={q}]]"
    )
}

fn button(name: &str) -> String {
    let q = lit(name);
    format!("//button[normalize-space(.)={q} or @aria-label={q}]")
}

fn link(scope: &str, name: &str) -> String {
    format!("{scope}//a[normalize-space(.)={}]", lit(name))
}

fn exact_text(text: &str) -> String {
    let q = lit(text);
    format!("//*[normalize-space(.)={q} and not(*[normalize-space(.)={q}])]")
}

const INTAKE: &str = "//*[@data-phase='intake']";

impl Session<'_> {
    fn block_request(&self, pattern: &str) -> Res<()> {
        self.cmd(
            Method::POST,
            "/goog/cdp/execute",
            Some(json!({"cmd":"Network.enable","params":{}})),
        )?;
        self.cmd(
            Method::POST,
            "/goog/cdp/execute",
            Some(json!({"cmd":"Network.setBlockedURLs","params":{"urls":[pattern]}})),
        )?;
        Ok(())
    }

    fn clear_blocked_requests(&self) -> Res<()> {
        self.cmd(
            Method::POST,
            "/goog/cdp/execute",
            Some(json!({"cmd":"Network.setBlockedURLs","params":{"urls":[]}})),
        )?;
        self.cmd(
            Method::POST,
            "/goog/cdp/execute",
            Some(json!({"cmd":"Network.enable","params":{}})),
        )?;
        Ok(())
    }

    fn cmd(&self, method: Method, path: &str, body: Option<Value>) -> Res<Value> {
        let url = format!("{}/session/{}{}", self.driver, self.id, path);
        raw(self.http, method, &url, body)
    }

    fn viewport(&self, width: u32, height: u32) -> Res<()> {
        self.cmd(Method::POST, "/goog/cdp/execute", Some(json!({
            "cmd": "Emulation.setDeviceMetricsOverride",
            "params": {"width": width, "height": height, "deviceScaleFactor": 1, "mobile": false}
        })))?;
        Ok(())
    }

    fn check_narrow_layout(&self) -> Res<()> {
        self.viewport(320, 640)?;
        let metrics = self.cmd(
            Method::POST,
            "/goog/cdp/execute",
            Some(json!({
                "cmd": "Page.getLayoutMetrics", "params": {}
            })),
        )?;
        let viewport = metrics["cssLayoutViewport"]["clientWidth"]
            .as_u64()
            .ok_or("missing viewport")?;
        let content = metrics["cssContentSize"]["width"]
            .as_u64()
            .ok_or("missing content width")?;
        if viewport > 320 || content > viewport {
            return Err(format!(
                "narrow layout has {content}px of content in a {viewport}px viewport"
            )
            .into());
        }
        Ok(())
    }

    fn navigate(&self, url: &str) -> Res<()> {
        self.cmd(Method::POST, "/url", Some(json!({ "url": url })))?;
        Ok(())
    }

    fn current_url(&self) -> Res<String> {
        Ok(self
            .cmd(Method::GET, "/url", None)?
            .as_str()
            .ok_or("current URL missing")?
            .to_owned())
    }

    fn elements(&self, using: &str, value: &str) -> Res<Vec<String>> {
        let v = self.cmd(
            Method::POST,
            "/elements",
            Some(json!({ "using": using, "value": value })),
        )?;
        let entries = v
            .as_array()
            .ok_or_else(|| format!("elements response missing array: {v}"))?;
        let mut ids = Vec::with_capacity(entries.len());
        for entry in entries {
            let id = entry[ELEMENT_KEY]
                .as_str()
                .ok_or_else(|| format!("element id missing in {entry}"))?
                .to_owned();
            ids.push(id);
        }
        Ok(ids)
    }

    fn find_css(&self, selector: &str) -> Res<String> {
        Ok(self
            .elements("css selector", selector)?
            .into_iter()
            .next()
            .ok_or_else(|| format!("element missing for {selector}"))?)
    }

    fn count_css(&self, selector: &str) -> Res<usize> {
        Ok(self.elements("css selector", selector)?.len())
    }

    fn find_all(&self, xpath: &str) -> Res<Vec<String>> {
        self.elements("xpath", xpath)
    }

    fn attr(&self, id: &str, name: &str) -> Res<Option<String>> {
        let value = self.cmd(
            Method::GET,
            &format!("/element/{id}/attribute/{name}"),
            None,
        )?;
        if value.is_null() {
            return Ok(None);
        }
        Ok(Some(
            value
                .as_str()
                .ok_or_else(|| format!("attribute {name} is not a string"))?
                .to_owned(),
        ))
    }

    fn css_value(&self, id: &str, name: &str) -> Res<String> {
        Ok(self
            .cmd(Method::GET, &format!("/element/{id}/css/{name}"), None)?
            .as_str()
            .ok_or_else(|| -> String { format!("css {name} missing") })?
            .to_owned())
    }

    fn text_content(&self, id: &str) -> Res<String> {
        let value = self.cmd(
            Method::GET,
            &format!("/element/{id}/property/textContent"),
            None,
        )?;
        Ok(value
            .as_str()
            .ok_or_else(|| format!("textContent missing for {id}"))?
            .to_owned())
    }

    fn rendered_text(&self, id: &str) -> Res<String> {
        let value = self.cmd(Method::GET, &format!("/element/{id}/text"), None)?;
        Ok(value
            .as_str()
            .ok_or_else(|| format!("rendered text missing for {id}"))?
            .to_owned())
    }

    fn document_dark(&self) -> Res<bool> {
        let id = self.find_css("html")?;
        Ok(self
            .attr(&id, "class")?
            .is_some_and(|c| c.split_whitespace().any(|t| t == "dark")))
    }

    fn performance_urls(&self) -> Res<Vec<String>> {
        let entries = self.cmd(Method::POST, "/log", Some(json!({ "type": "performance" })))?;
        let mut urls = self.logs.borrow_mut();
        for entry in entries.as_array().ok_or("performance log missing")? {
            let text = entry["message"]
                .as_str()
                .ok_or("performance log message missing")?;
            let entry: Value = serde_json::from_str(text)?;
            let event = &entry["message"];
            if event["method"] != "Network.requestWillBeSent" {
                continue;
            }
            if event["params"]["type"] == "Document" {
                urls.clear();
            }
            let url = event["params"]["request"]["url"]
                .as_str()
                .ok_or("performance request URL missing")?;
            urls.push(url.to_owned());
        }
        Ok(urls.clone())
    }

    fn query_of(url: &str) -> Option<Vec<(&str, &str)>> {
        let rest = url.split_once("//")?.1;
        let path = rest.split(['?', '#']).next()?;
        if !path.ends_with("/session-rows") {
            return None;
        }
        let query = rest.split_once('?')?.1.split('#').next()?;
        Some(
            query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .collect(),
        )
    }

    fn session_rows_filters(urls: &[String]) -> bool {
        urls.iter().any(|url| {
            let query = match Session::query_of(url) {
                Some(q) => q,
                None => return false,
            };
            let expected = [
                ("sort", "created"),
                ("groupBy", "status"),
                ("owner", "mine"),
                ("status", "waiting"),
            ];
            expected
                .iter()
                .all(|(k, v)| query.iter().any(|(a, b)| a == k && b == v))
        })
    }

    fn layout_metrics(&self) -> Res<(u64, u64)> {
        let metrics = self.cmd(
            Method::POST,
            "/goog/cdp/execute",
            Some(json!({ "cmd": "Page.getLayoutMetrics", "params": {} })),
        )?;
        Ok((
            metrics["cssLayoutViewport"]["clientWidth"]
                .as_u64()
                .ok_or("missing viewport")?,
            metrics["cssContentSize"]["width"]
                .as_u64()
                .ok_or("missing content width")?,
        ))
    }

    fn page_view(&self) -> Res<Value> {
        let title = self
            .cmd(Method::GET, "/title", None)?
            .as_str()
            .ok_or("page title missing")?
            .to_owned();
        let body = self.find("//body")?;
        let text: String = self.rendered_text(&body)?.chars().take(800).collect();
        let fields = self
            .find_all("//label")?
            .iter()
            .map(|id| self.rendered_text(id))
            .collect::<Res<Vec<_>>>()?;
        Ok(json!({
            "title": title,
            "text": text,
            "fields": fields
        }))
    }

    fn find(&self, xpath: &str) -> Res<String> {
        until(xpath, || {
            let v = self.cmd(
                Method::POST,
                "/element",
                Some(json!({ "using": "xpath", "value": xpath })),
            )?;
            Ok(Some(
                v[ELEMENT_KEY]
                    .as_str()
                    .ok_or_else(|| format!("element id missing in {v}"))?
                    .to_owned(),
            ))
        })
    }

    fn count(&self, xpath: &str) -> Res<usize> {
        Ok(self.elements("xpath", xpath)?.len())
    }

    fn check_draft(&self, title: &str, description: &str) -> Res<()> {
        for (label, expected) in [("Title", title), ("Description", description)] {
            let id = self.find(&field(label))?;
            let actual = self.cmd(Method::GET, &format!("/element/{id}/property/value"), None)?;
            if actual != expected {
                return Err(format!("{label}: expected {expected:?}, got {actual}").into());
            }
        }
        Ok(())
    }

    fn wait_text(&self, text: &str) -> Res<()> {
        let xpath = exact_text(text);
        until(text, || Ok((self.count(&xpath)? > 0).then_some(())))
    }

    fn click(&self, xpath: &str) -> Res<()> {
        let id = self.find(xpath)?;
        self.cmd(
            Method::POST,
            &format!("/element/{id}/click"),
            Some(json!({})),
        )?;
        Ok(())
    }

    fn fill(&self, xpath: &str, text: &str) -> Res<()> {
        let id = self.find(xpath)?;
        self.cmd(
            Method::POST,
            &format!("/element/{id}/click"),
            Some(json!({})),
        )?;
        self.cmd(
            Method::POST,
            &format!("/element/{id}/value"),
            Some(json!({ "text": format!("\u{e009}a\u{e000}\u{e003}{text}") })),
        )?;
        if self.cmd(Method::GET, &format!("/element/{id}/property/value"), None)? != text {
            return Err(format!("field did not accept replacement input: {xpath}").into());
        }
        Ok(())
    }

    fn browser_errors(&self) -> Res<Vec<String>> {
        let entries = self.cmd(Method::POST, "/log", Some(json!({ "type": "browser" })))?;
        let entries = entries.as_array().ok_or("browser log missing")?;
        let mut errors = Vec::new();
        for entry in entries {
            let message = entry["message"]
                .as_str()
                .ok_or("browser log message missing")?;
            if message.contains("Uncaught") {
                errors.push(message.to_owned());
            }
        }
        Ok(errors)
    }
}

fn work_project(url: &str, base: &str) -> Option<String> {
    let rest = url.strip_prefix(base)?;
    let path = rest.split(['?', '#']).next()?.trim_end_matches('/');
    let segs: Vec<&str> = path.split('/').collect();
    match segs.as_slice() {
        ["", "factories", id, "work"] if !id.is_empty() => Some((*id).to_owned()),
        _ => None,
    }
}

fn is_wasm(url: &str) -> bool {
    url.split(['?', '#'])
        .next()
        .is_some_and(|p| p.ends_with(".wasm"))
}

fn work_item(http: &Client, cards_url: &str, title: &str) -> Res<Value> {
    let response: Value = http.get(cards_url).send()?.error_for_status()?.json()?;
    response["workItems"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["title"] == title))
        .cloned()
        .ok_or_else(|| format!("work item {title:?} missing from the project read").into())
}

fn assert_stale_card_patch_rejected(
    http: &Client,
    base: &str,
    cards: &str,
    item_id: &str,
    revision: &str,
    title: &str,
) -> Res<()> {
    let before = work_item(http, cards, title)?;
    let response = http
        .patch(format!("{base}/web/factory/work-items/{item_id}"))
        .header("x-factory-revision", revision)
        .json(&json!({
            "title": "Rejected stale save",
            "description": "Must remain unchanged."
        }))
        .send()?;
    let status = response.status();
    let error: Value = response.json()?;
    if status.as_u16() != 409 || error["error"] != "work_item_update_conflict" {
        return Err(format!("stale card PATCH returned {status}: {error}").into());
    }
    let after = work_item(http, cards, title)?;
    if after["revision"] != before["revision"]
        || after["workItem"]["revision"] != before["workItem"]["revision"]
        || after["title"] != before["title"]
        || after["description"] != before["description"]
    {
        return Err(format!(
            "rejected stale PATCH changed the card: before={before}, after={after}"
        )
        .into());
    }
    Ok(())
}

fn verify_wasm(http: &Client, s: &Session<'_>, base: &str) -> Res<()> {
    let wasm_url = until("WASM resource entry", || {
        Ok(s.performance_urls()?
            .into_iter()
            .find(|n| n.starts_with(&format!("{base}/")) && is_wasm(n)))
    })?;
    let resp = http.get(&wasm_url).send()?;
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    if !resp.status().is_success() || content_type != Some("application/wasm") {
        return Err(format!(
            "WASM {wasm_url}: status {} content-type {content_type:?}",
            resp.status()
        )
        .into());
    }
    Ok(())
}

fn scenario(http: &Client, s: &Session<'_>, base: &str, shot: Option<&str>) -> Res<()> {
    s.cmd(
        Method::POST,
        "/timeouts",
        Some(json!({ "pageLoad": 15000, "script": 10000 })),
    )?;
    s.navigate(base)?;
    verify_wasm(http, s, base)?;

    s.fill(&field("Factory name"), "Browser parity factory")?;
    s.click(&button("Continue"))?;
    s.wait_text("Step 2 of 2")?;
    s.click(&button("Back"))?;
    s.click(&button("Continue"))?;
    s.wait_text("Factory name: Browser parity factory")?;
    let recovery = std::env::var("SCARLETT_PARITY_FEED_RECOVERY").as_deref() == Ok("yes");
    if recovery {
        s.block_request("*/web/factory/projects/*/boards/work*")?;
    }
    s.click(&button("Create factory"))?;
    let project = until("Work board route", || {
        Ok(work_project(&s.current_url()?, base))
    })?;
    if recovery {
        s.find("//*[@data-testid='retry-board']")?;
        s.block_request("*/web/factory/projects/*/boards/work/phases*")?;
        s.click(&button("Retry board"))?;
        s.find("//*[@data-testid='retry-board-view']")?;
        s.clear_blocked_requests()?;
        s.click(&button("Retry board view"))?;
        s.find(INTAKE)?;
        println!("PASS: recovered board definition and work items without reloading");
    }
    s.wait_text("Browser parity factory")?;
    s.wait_text("Live")?;
    let cards = format!("{base}/web/factory/projects/{project}/work-items");

    let create_card = |title: &str| -> Res<()> {
        let status = http
            .post(&cards)
            .json(&json!({ "title": title, "board": "work" }))
            .send()?
            .status();
        if status.as_u16() != 200 {
            return Err(format!("creating {title} returned {status}").into());
        }
        Ok(())
    };
    let intake = INTAKE;
    if recovery {
        let connecting = "//*[@class='connection' and normalize-space(.)='Connecting…']";
        let missed = "Created during feed outage";
        println!("READY: interrupt the board feed");
        s.find(connecting)?;
        create_card(missed)?;
        if s.count(connecting)? != 1 {
            return Err("feed reconnected before the outage write was verified".into());
        }
        s.find("//*[@class='connection' and normalize-space(.)='Live']")?;
        s.find(&link(intake, missed))?;
        println!("PASS: recovered the missed card before any subsequent board update");
    }

    create_card("External feed card")?;
    s.find(&link(intake, "External feed card"))?;

    s.click(&button("New work item"))?;
    s.fill(&field("Title"), "Governed browser move")?;
    s.fill(&field("Description"), "Created by the WASM client.")?;
    s.click(&button("New work item"))?;
    s.click(&button("New work item"))?;
    s.check_draft("Governed browser move", "Created by the WASM client.")?;
    s.click(&button("Create work item"))?;
    s.find("//p[@role='status']/a[normalize-space(.)='Open new work item']")?;
    s.find(&link(intake, "Governed browser move"))?;
    s.fill(&field("Search work items"), "Governed browser")?;
    s.click(&button("Search"))?;
    s.wait_text(if recovery {
        "1 of 3 work items"
    } else {
        "1 of 2 work items"
    })?;
    if s.count(&link(intake, "External feed card"))? != 0 {
        return Err("search left the non-matching card visible".into());
    }
    s.click(&link(intake, "Governed browser move"))?;
    s.wait_text("Created by the WASM client.")?;
    if s.count("//a[normalize-space(.)='Open new work item']")? != 0 {
        return Err("creation notice still points to the open work item".into());
    }
    let item = work_item(http, &cards, "Governed browser move")?;
    let item_id = item["id"].as_str().ok_or("created work item id missing")?;
    let history = "//*[@data-testid='card-timeline']/ol";
    s.find(&format!(
        "{history}/li[1][@data-stage='intake'][@data-state='current']"
    ))?;

    s.fill(&field("Title"), " ")?;
    s.fill(&field("Description"), "Updated by the WASM client.")?;
    s.wait_text("Unsaved changes")?;
    s.click(&button("Save"))?;
    s.wait_text("Title is required")?;
    let invalid_title_record = work_item(http, &cards, "Governed browser move")?;
    if invalid_title_record["title"] != "Governed browser move"
        || invalid_title_record["description"] != "Created by the WASM client."
    {
        return Err(format!("invalid title mutated persisted card: {invalid_title_record}").into());
    }
    s.fill(&field("Title"), "Governed browser edit")?;
    s.click(&button("Save"))?;
    s.wait_text("Saved")?;
    s.wait_text("Updated by the WASM client.")?;
    s.fill(&field("Title"), "Local stale draft")?;
    s.fill(
        &field("Description"),
        "Keep this draft after a concurrent edit.",
    )?;
    s.click(&link("//article", "Back to board"))?;
    s.click(&link(intake, "Governed browser edit"))?;
    s.wait_text("Unsaved changes")?;
    let before_concurrent = work_item(http, &cards, "Governed browser edit")?;
    let stale_revision = format!(
        "{}:{}",
        before_concurrent["revision"], before_concurrent["workItem"]["revision"]
    );
    let concurrent = http
        .patch(format!("{base}/web/factory/work-items/{item_id}"))
        .json(&json!({
            "title": "Server concurrent edit",
            "description": "Saved by another editor."
        }))
        .send()?;
    let concurrent_status = concurrent.status();
    let concurrent_item: Value = concurrent.json()?;
    if !concurrent_status.is_success()
        || concurrent_item["workItem"]["title"] != "Server concurrent edit"
    {
        return Err(format!(
            "concurrent card update failed with {concurrent_status}: {concurrent_item}"
        )
        .into());
    }
    assert_stale_card_patch_rejected(
        http,
        base,
        &cards,
        item_id,
        &stale_revision,
        "Server concurrent edit",
    )?;
    s.find("//*[@role='alert' and contains(., 'This work item changed on the server')]")?;
    s.check_draft(
        "Local stale draft",
        "Keep this draft after a concurrent edit.",
    )?;
    s.find("//button[normalize-space(.)='Save' and @disabled]")?;
    s.click(&button("Load server version (discards edits)"))?;
    s.check_draft("Server concurrent edit", "Saved by another editor.")?;
    if s.count("//*[@class='dirty' and normalize-space(.)='Unsaved changes']")? != 0 {
        return Err("server version still marked dirty".into());
    }
    if let Some(path) = shot {
        let png = s.cmd(Method::GET, "/screenshot", None)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(png.as_str().ok_or("screenshot missing")?)?;
        std::fs::write(path, bytes)?;
    }
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    s.wait_text("Server concurrent edit")?;
    s.wait_text("Saved by another editor.")?;

    if !is_uuid(&project) || !is_uuid(item_id) {
        return Err("multi-stage browser fixture requires UUID project and card IDs".into());
    }
    let before_multi = work_item(http, &cards, "Server concurrent edit")?;
    let set_stages = |stages: &str, history: &str| {
        load_fixture(&format!(
            "UPDATE factory_board_items SET stages='{stages}'::jsonb, stage_history={history},
                revision=revision+1, updated_at=clock_timestamp(), changed_at=clock_timestamp()
             WHERE org_id='local' AND factory_project_id='{project}' AND id='{item_id}'::uuid;
             UPDATE factory_board_versions SET version=gen_random_uuid()::text, updated_at=clock_timestamp()
             WHERE org_id='local' AND factory_project_id='{project}'"
        ))
    };
    set_stages(
        r#"["intake","planning"]"#,
        "stage_history || jsonb_build_array(jsonb_build_object('stage','planning','enteredAt',clock_timestamp(),'by','local'))",
    )?;
    let seeded_multi = work_item(http, &cards, "Server concurrent edit")?;
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    s.wait_text("Stage: Intake, Planning")?;
    s.find("//*[normalize-space(.)='Moving a work item requires a single active stage.']")?;
    if s.count("//label[normalize-space(.)='Move to']")? != 0 {
        return Err("multi-stage card still offers a move control".into());
    }
    let multi_stage = work_item(http, &cards, "Server concurrent edit")?;
    if seeded_multi["stages"] != json!(["intake", "planning"])
        || seeded_multi["revision"]
            != before_multi["revision"]
                .as_u64()
                .ok_or("missing revision")?
                + 1
        || !seeded_multi["stageHistory"]
            .as_array()
            .is_some_and(|history| {
                history.iter().any(|entry| {
                    entry["stage"] == "planning"
                        && entry["exitedAt"].is_null()
                        && entry["enteredAt"]
                            .as_str()
                            .is_some_and(|value| !value.is_empty())
                })
            })
        || multi_stage["stages"] != seeded_multi["stages"]
        || multi_stage["revision"] != seeded_multi["revision"]
        || multi_stage["stageHistory"] != seeded_multi["stageHistory"]
    {
        return Err(format!("multi-stage refusal changed the card: {multi_stage}").into());
    }
    set_stages(
        r#"["intake"]"#,
        "stage_history - (jsonb_array_length(stage_history)-1)",
    )?;
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    s.wait_text("Stage: Intake")?;

    s.click(&format!("{}//option[@value='canceled']", field("Move to")))?;
    s.click(&button("Move work item"))?;
    s.wait_text("Stage: Canceled")?;
    let verify_history = || -> Res<()> {
        s.find(&format!("{history}/li[1][@data-stage='intake'][@data-state='exited']//p[@data-testid='card-timeline-exited']/time[@datetime]"))?;
        s.find(&format!("{history}/li[2][@data-stage='canceled'][@data-state='current']//*[@data-testid='card-timeline-current']"))?;
        Ok(())
    };
    verify_history()?;
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    s.wait_text("Stage: Canceled")?;
    verify_history()?;

    verify_project_controls(http, s, base, &project)?;
    verify_board_removal(http, s, base, &project)?;
    verify_work_repair(s, base, &project)?;
    verify_transcript(s, base, &project)?;
    for _ in 0..2 {
        s.cmd(Method::POST, "/back", Some(json!({})))?;
    }
    s.find(INTAKE)?;
    s.wait_text("Live")?;
    let restored = "Created after browser history restore";
    http.post(&cards)
        .json(&json!({ "title": restored, "board": "work" }))
        .send()?
        .error_for_status()?;
    s.find(&link(INTAKE, restored))?;

    let errors = s.browser_errors()?;
    if !errors.is_empty() {
        return Err(format!("page errors: {errors:?}").into());
    }
    println!(
        "PASS: WASM onboarding, live board and card lifecycle with persisted history, board creation and settings, revision-checked board deletion, intake editing and ordering, overview, session filters and transcript pagination, attention, knowledge, theme, models, and factory details"
    );
    Ok(())
}

fn verify_project_controls(http: &Client, s: &Session<'_>, base: &str, project: &str) -> Res<()> {
    let sidebar = "//aside";
    let refresh = || s.cmd(Method::POST, "/refresh", Some(json!({})));

    s.wait_text("No sessions yet.")?;
    verify_session_filters(s)?;

    s.click(&link(sidebar, "Board settings"))?;
    s.fill(&field("Board name"), "Renamed Work")?;
    s.click(&button("Save changes"))?;
    let board_name = |name| {
        s.find(&format!(
            "//main[@data-testid='board-settings-page']//h1[.='{name}']"
        ))
    };
    board_name("Renamed Work")?;
    s.click(&button("Reset to default"))?;
    s.click(&button("Reset"))?;
    board_name("Work")?;

    s.click(&link(sidebar, "Routing"))?;
    s.wait_text("Intake routing")?;
    create_intake_rule(s, "Browser parity intake", "work_item.opened")?;
    create_intake_rule(s, "Different event", "work_item.closed")?;
    create_intake_rule(s, "Second opened rule", "work_item.opened")?;
    let rules = "//*[@data-testid='intake-routes']/li";
    let mut expected = intake_rule_names(s)?;
    let index = |name| {
        expected
            .iter()
            .position(|rule| rule == name)
            .ok_or_else(|| format!("missing rule {name}"))
    };
    let (from, to) = (
        index("Browser parity intake")?,
        index("Second opened rule")?,
    );
    let (from, to) = (from.min(to), from.max(to));
    let first = format!("{rules}[strong={}]", lit(&expected[from]));
    let second = format!("{rules}[strong={}]", lit(&expected[to]));
    let editor = "//*[@data-testid='intake-route-editor']";
    s.click(&format!("{second}/button[normalize-space(.)='Edit']"))?;
    s.fill(
        &format!("{editor}//input[@name='name']"),
        "Draft during reorder",
    )?;
    s.find(&format!(
        "{second}//input[@data-testid='intake-route-enabled' and @disabled]"
    ))?;
    s.find(&format!(
        "{second}/button[normalize-space(.)='Check earlier' and @disabled]"
    ))?;
    expected.swap(from, to);
    let wait_order = || {
        until("intake rule order", || {
            let observed = intake_rule_names(s)?;
            if observed == expected {
                Ok(Some(()))
            } else {
                Err(format!("expected {expected:?}, got {observed:?}").into())
            }
        })
    };
    s.click(&format!(
        "{first}//button[normalize-space(.)='Check later']"
    ))?;
    wait_order()?;
    let draft = s.find(&format!("{second}{editor}//input[@name='name']"))?;
    if s.cmd(
        Method::GET,
        &format!("/element/{draft}/property/value"),
        None,
    )? != "Draft during reorder"
    {
        return Err("reordering another rule lost the open draft".into());
    }
    s.click(&button("Discard changes"))?;
    s.click(&button("Close editor"))?;
    s.find(&format!(
        "{second}//input[@data-testid='intake-route-enabled' and not(@disabled)]"
    ))?;
    refresh()?;
    wait_order()?;
    let old_rule = format!("{rules}[strong='Browser parity intake']");
    s.click(&format!("{old_rule}/button[normalize-space(.)='Edit']"))?;
    s.fill(
        &format!("{editor}//input[@name='name']"),
        "Renamed browser intake",
    )?;
    let mut lock = fixture_db()
        .args([
            "-At",
            "-c",
            "BEGIN; LOCK factory_intake_routes IN SHARE MODE; SELECT 'locked'",
            "-f",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut ready = String::new();
    BufReader::new(lock.stdout.take().ok_or("missing lock output")?).read_line(&mut ready)?;
    if ready.trim() != "locked" {
        return Err("could not hold the intake update".into());
    }
    s.click(&button("Save rule"))?;
    s.find(&format!("{editor}//button[@type='submit' and @disabled]"))?;
    if s.count(&format!(
        "{editor}//*[self::input or self::button][not(@disabled)]"
    ))? != 0
    {
        return Err("intake editor accepted changes while saving".into());
    }
    if !lock.wait()?.success() {
        return Err("could not release the intake write lock".into());
    }
    let renamed = format!("{rules}[strong='Renamed browser intake']");
    s.find(&renamed)?;
    if s.count(&old_rule)? != 0 {
        return Err("saved rule left the old name visible".into());
    }
    s.click(&format!("{renamed}/button[normalize-space(.)='Edit']"))?;
    s.fill(
        &format!("{editor}//input[@name='name']"),
        "Local stale intake draft",
    )?;
    let external_name = "External intake rename";
    let external_update = fixture_db()
        .args([
            "-At",
            "-c",
            &format!(
                "UPDATE factory_intake_routes SET name='{external_name}', revision=revision+1, updated_at=now() WHERE org_id='local' AND factory_project_id='{project}' AND name='Renamed browser intake' RETURNING name"
            ),
        ])
        .output()?;
    if !external_update.status.success()
        || String::from_utf8_lossy(&external_update.stdout).trim() != external_name
    {
        return Err(format!(
            "guarded concurrent intake rename failed: {} {}",
            external_update.status,
            String::from_utf8_lossy(&external_update.stdout)
        )
        .into());
    }
    s.click(&button("Save rule"))?;
    s.find("//*[@data-testid='intake-route-conflict' and @role='alert']")?;
    for action in ["Save rule", "Delete rule"] {
        s.find(&format!(
            "{editor}//button[normalize-space(.)='{action}' and @disabled]"
        ))?;
    }
    let reload = "//*[@data-testid='intake-route-conflict-reload']";
    s.block_request("*/intake-routes?*")?;
    s.click(reload)?;
    s.find(&format!("{editor}//*[@role='alert' and not(@data-testid)]"))?;
    s.clear_blocked_requests()?;
    let draft_input = s.find(&format!("{editor}//input[@name='name']"))?;
    let draft_name = s.cmd(
        Method::GET,
        &format!("/element/{draft_input}/property/value"),
        None,
    )?;
    if draft_name.as_str() != Some("Local stale intake draft") {
        return Err(format!("stale intake draft changed to {draft_name}").into());
    }
    s.click(reload)?;
    let renamed = format!("{rules}[strong='{external_name}']");
    s.find(&renamed)?;
    until("intake editor close after conflict reload", || {
        Ok((s.count(editor)? == 0).then_some(()))
    })?;
    s.click(&format!(
        "{renamed}//input[@data-testid='intake-route-enabled']"
    ))?;
    s.find(&format!("{renamed}[@data-enabled='false']"))?;
    refresh()?;
    s.find(&format!("{renamed}[@data-enabled='false']"))?;
    s.click(&format!(
        "{renamed}//input[@data-testid='intake-route-enabled']"
    ))?;
    s.find(&format!("{renamed}[@data-enabled='true']"))?;

    verify_create_board(s, base, project)?;
    s.click(&link(sidebar, "Work"))?;
    s.click(&link(sidebar, "Routing"))?;
    let boards = "//*[@data-testid='intake-board-order-list']";
    let second = s.find(&format!("{boards}/li[2]/strong"))?;
    let name = s.cmd(Method::GET, &format!("/element/{second}/text"), None)?;
    let name = lit(name.as_str().ok_or("missing second board name")?);
    let first_board = format!("{boards}/li[1]/strong[normalize-space(.)={name}]");
    let earlier = format!(
        "{boards}/li[2][strong={name}]//button[normalize-space(.)='Check earlier' and not(@disabled)]"
    );
    s.click(&earlier)?;
    s.find(&first_board)?;
    s.click(&button("Discard"))?;
    s.find(&earlier)?;
    if s.count(&first_board)? != 0 || s.count(&button("Save order"))? != 0 {
        return Err("discard changed stored intake board order".into());
    }
    s.click(&earlier)?;
    s.click(&button("Save order"))?;
    s.wait_text("Intake order saved.")?;
    refresh()?;
    s.find(&first_board)?;

    s.click(&link(sidebar, "Board settings"))?;
    s.find("//*[@data-testid='board-phases']//*[@data-phase='intake']")?;

    verify_overview(s, project)?;

    s.click(&link(sidebar, "Needs Attention"))?;
    s.wait_text("Live")?;
    s.click(&format!("{}//option[@value='archived']", field("View")))?;
    s.find("//*[@data-testid='factory-attention']")?;

    if s.count(&link(sidebar, "Knowledge"))? != 0 {
        return Err("knowledge link appeared despite the feature being disabled".into());
    }
    s.navigate(&format!("{base}/factories/{project}/knowledge"))?;
    s.wait_text("Knowledge is not available in this version.")?;

    s.click(&link(sidebar, "Settings"))?;
    s.wait_text("Preferences")?;
    s.click(&link(
        "//nav[@aria-label='Settings sections']",
        "Preferences",
    ))?;
    until("Preferences route", || {
        Ok(s.current_url()?
            .ends_with("/settings/preferences")
            .then_some(()))
    })?;
    s.find("//p[starts-with(., 'Color scheme for the interface.')]")?;
    s.click(&format!("{}//option[@value='dark']", field("Theme")))?;
    refresh()?;
    until("saved dark theme", || Ok(s.document_dark()?.then_some(())))?;
    s.click(&link("//nav[@aria-label='Settings sections']", "Models"))?;
    model_settings::verify_model_packs(http, s, base, project)?;
    verify_connections(http, s, base)?;
    s.click(&link(
        "//nav[@aria-label='Settings sections']",
        "Repositories",
    ))?;
    verify_environment_drafts(http, s, base, project)?;
    s.wait_text("No repositories are linked to this factory.")?;
    verify_factory_details(http, s, base, project)?;
    Ok(())
}

fn verify_environment_drafts(http: &Client, s: &Session<'_>, base: &str, project: &str) -> Res<()> {
    let directory = "//input[@id='settings-workdir']";
    let command = "//input[@id='settings-setup-command']";
    let save_path = button("Save working directory");
    let save_command = button("Save setup command");
    let check = |selector: &str, expected: &str| -> Res<()> {
        let id = s.find(selector)?;
        let value = s.cmd(Method::GET, &format!("/element/{id}/property/value"), None)?;
        if value != expected {
            return Err(format!("lost repository edit in {selector}, found {value}").into());
        }
        Ok(())
    };
    let persisted = |key: &str, expected: Option<&str>| {
        until("saved repository setting", || {
            let state: Value = http
                .get(format!("{base}/web/factory/projects/{project}/environment"))
                .send()?
                .error_for_status()?
                .json()?;
            Ok((state["environment"].get(key) == Some(&json!(expected))).then_some(()))
        })
    };
    s.fill(directory, "relative")?;
    s.find(&format!("{save_path}[@disabled]"))?;
    s.fill(directory, "/workspace/first")?;
    s.fill(command, "pwd")?;
    s.click(&format!("{save_path}[not(@disabled)]"))?;
    persisted("sandboxWorkingDirectory", Some("/workspace/first"))?;
    s.find(&format!(
        "{save_command}[not(@disabled) and {save_path}[@disabled]]"
    ))?;
    check(command, "pwd")?;
    s.fill(directory, "/workspace/second")?;
    s.click(&save_command)?;
    persisted("workspaceSetupCommand", Some("pwd"))?;
    s.find(&format!(
        "{save_path}[not(@disabled) and {save_command}[@disabled]]"
    ))?;
    check(directory, "/workspace/second")?;
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    check(directory, "/workspace/first")?;
    check(command, "pwd")?;
    s.fill(command, "")?;
    s.click(&save_command)?;
    s.click(&button("Confirm clearing setup command"))?;
    persisted("workspaceSetupCommand", None)?;
    s.find(&format!("{save_command}[@disabled]"))?;
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    check(command, "")?;
    println!(
        "PASS: repository path validation, independent drafts, reload and confirmed setup command clearing"
    );
    Ok(())
}

fn verify_connections(http: &Client, s: &Session<'_>, base: &str) -> Res<()> {
    s.click(&link(
        "//nav[@aria-label='Settings sections']",
        "Connections",
    ))?;
    let input = "//input[@id='github-pat-token' and @type='password']";
    let url = format!("{base}/web/github/pat");
    let status = || -> Res<Value> { Ok(http.get(&url).send()?.error_for_status()?.json()?) };
    let check = |default: bool, reviewer: bool| -> Res<()> {
        for (kind, configured) in [("default", default), ("reviewer", reviewer)] {
            if configured {
                s.find(&format!("//button[@data-pat-remove='{kind}']"))?;
            } else {
                s.wait_text(&format!("No {kind} GitHub token is stored."))?;
            }
        }
        if status()? != json!({"configured": default, "reviewerConfigured": reviewer}) {
            return Err("unexpected token status response".into());
        }
        let id = s.find(input)?;
        if s.cmd(Method::GET, &format!("/element/{id}/property/value"), None)? != ""
            || s.cmd(Method::GET, "/source", None)?
                .as_str()
                .ok_or("page source missing")?
                .contains("synthetic-browser-pat-")
        {
            return Err("token still present in page".into());
        }
        Ok(())
    };
    check(false, false)?;
    let mut attempted = Vec::new();
    let result = (|| -> Res<()> {
        for service in ["GitHub", "GitLab", "Slack", "Linear"] {
            s.find(&format!(
                "//section[@data-connection='{service}']//*[@data-connection-guidance]"
            ))?;
        }
        s.fill(input, "   ")?;
        s.find("//button[@data-pat-save and @disabled]")?;
        for value in ["embedded space", &"a".repeat(501)] {
            s.fill(input, value)?;
            s.find("//input[@id='github-pat-token' and @aria-invalid='true']")?;
            s.find("//button[@data-pat-save and @disabled]")?;
        }
        for (kind, flag) in [
            ("default", "configured"),
            ("reviewer", "reviewerConfigured"),
        ] {
            s.click(&format!(
                "//select[@id='github-pat-kind']/option[@value='{kind}']"
            ))?;
            s.fill(input, &format!("synthetic-browser-pat-{kind}"))?;
            attempted.push((kind, flag));
            s.click("//button[@data-pat-save and not(@disabled)]")?;
            check(true, kind == "reviewer")?;
        }
        s.cmd(Method::POST, "/refresh", Some(json!({})))?;
        check(true, true)?;
        s.click("//button[@data-pat-remove='default']")?;
        s.click("//*[@data-pat-confirm='default']//button[.='Cancel']")?;
        check(true, true)?;
        for kind in ["default", "reviewer"] {
            s.click(&format!(
                "//button[@data-pat-remove='{kind}' and not(@disabled)]"
            ))?;
            s.click(&button("Confirm removal"))?;
            check(false, kind == "default")?;
        }
        s.cmd(Method::POST, "/refresh", Some(json!({})))?;
        check(false, false)?;
        Ok(())
    })();
    if let Err(error) = result {
        let cleanup = || -> Res<()> {
            let flags = status()?;
            for (kind, flag) in attempted {
                if flags[flag] == true {
                    http.delete(format!("{url}?kind={kind}"))
                        .send()?
                        .error_for_status()?;
                }
            }
            if status()? != json!({"configured": false, "reviewerConfigured": false}) {
                return Err("synthetic GitHub token cleanup did not restore empty status".into());
            }
            Ok(())
        };
        if let Err(failure) = cleanup() {
            return Err(format!("{error}. GitHub token cleanup failed: {failure}").into());
        }
        return Err(error);
    }
    println!(
        "PASS: connection setup, independent GitHub tokens, masked entry, reload, canceled and confirmed removal"
    );
    Ok(())
}

fn verify_session_filters(s: &Session<'_>) -> Res<()> {
    let reset = "//button[@data-testid='session-filter-reset']";
    s.click("//details[@class='recent-sessions' and not(@open)]/summary")?;
    s.click("//details[@class='session-filter-disclosure' and not(@open)]/summary")?;
    s.find(&format!("{reset}[@disabled]"))?;
    for (control, value) in [
        ("sort", "created"),
        ("group", "status"),
        ("owner", "mine"),
        ("status", "waiting"),
    ] {
        s.click(&format!(
            "//select[@data-testid='session-filter-{control}']/option[@value='{value}']"
        ))?;
    }
    s.wait_text("No sessions match these filters.")?;
    until("real filtered sessions read", || {
        Ok(Session::session_rows_filters(&s.performance_urls()?).then_some(()))
    })?;
    s.click(reset)?;
    s.wait_text("No sessions yet.")?;
    s.find(&format!("{reset}[@disabled]"))?;
    Ok(())
}

fn verify_repository_inventory(s: &Session<'_>, base: &str) -> Res<()> {
    let project = "a1000000-0000-4000-8000-000000000001";
    s.navigate(&format!("{base}/factories/{project}/settings/repositories"))?;
    let inventory = "//section[@aria-labelledby='settings-repository-inventory']";
    let build_history = "//section[@aria-labelledby='settings-build-history']";
    s.find(&format!("{build_history}/h2[.='Build history']"))?;
    s.find(&format!(
        "{build_history}/p[@role='status' and .='This factory keeps no build history.']"
    ))?;
    if s.count(&format!("{build_history}//button | {build_history}//pre"))? != 0 {
        return Err("repository settings rendered build controls or logs without history".into());
    }
    s.find(&format!("{inventory}//li[5][@data-membership='Active'][.//strong='acme/beta']//*[@role='alert' and .='Synthetic build failure']"))?;
    s.find(&format!(
        "{inventory}//li[1][@data-membership='Active'][.//strong='acme-gl/alpha'][.//dd='develop']"
    ))?;
    s.find(&format!(
        "{inventory}//li[3][.//strong='acme/alpha'][.//dd='Configured']"
    ))?;
    s.find(&format!("{inventory}//li[4][@data-membership='Excluded'][.//strong='Repository details unavailable']"))?;
    if s.count(&format!("{inventory}//li"))? != 6
        || s.count("//*[contains(text(), 'other/secret')]")? != 0
    {
        return Err("repository inventory rendered unexpected items or out-of-org metadata".into());
    }
    let hidden_controls = s.count(&format!(
        "{inventory}//li[.//strong='Repository details unavailable']//button[@data-repository-toggle]"
    ))?;
    if hidden_controls != 0 {
        return Err("repository without visible metadata rendered an environment toggle".into());
    }
    verify_repository_environment_toggle(s, base, project)?;
    let dl = s.find_css(".repository-inventory dl")?;
    let excluded = s.find_css(".repository-inventory [data-membership=Excluded]")?;
    let columns = s
        .css_value(&dl, "grid-template-columns")?
        .split_whitespace()
        .count();
    let border = s.css_value(&excluded, "border-top-style")?;
    if columns != 2 || border != "dashed" {
        return Err(format!(
            "unexpected desktop inventory layout: columns={columns}, excluded border {border}"
        )
        .into());
    }
    s.viewport(390, 844)?;
    let (viewport, content) = s.layout_metrics()?;
    let columns = s
        .css_value(&dl, "grid-template-columns")?
        .split_whitespace()
        .count();
    if viewport != 390 || content > viewport || columns != 1 {
        return Err(format!(
            "unexpected narrow inventory layout: viewport={viewport}, content={content}, columns={columns}"
        )
        .into());
    }
    verify_factory_switcher(s, base, project)?;
    println!(
        "PASS: ordered linked repositories, environment toggle persistence, hidden metadata, no-history state, narrow layout, and factory switching"
    );
    Ok(())
}

fn verify_repository_environment_toggle(s: &Session<'_>, base: &str, project: &str) -> Res<()> {
    let settings = format!("{base}/factories/{project}/settings/repositories");
    let button = |state: &str, label: &str| {
        format!(
            "//li[@data-membership='{state}']//button[@data-repository-toggle='acme-gl/alpha' and normalize-space(.)='{label}']"
        )
    };
    let active = button("Active", "Exclude from environment");
    let excluded = button("Excluded", "Include in environment");
    let unaffected = "//li[@data-membership='Active'][.//strong='acme/alpha']";
    s.find(unaffected)?;
    check_stale_selection(
        s,
        "factory_project_repositories",
        "e1000000-0000-4000-8000-000000000005",
        &active,
        "Factory returned HTTP 404",
    )?;
    for (before, after) in [(&active, &excluded), (&excluded, &active)] {
        s.click(before)?;
        s.find(after)?;
        if s.count("//p[@role='alert' and .='Factory returned HTTP 404']")? != 0 {
            return Err("stale repository error remained after a successful retry".into());
        }
        s.find(unaffected)?;
        s.navigate(&settings)?;
        s.find(after)?;
        s.find(unaffected)?;
    }
    Ok(())
}

fn verify_factory_switcher(s: &Session<'_>, base: &str, project: &str) -> Res<()> {
    s.viewport(1200, 900)?;
    s.navigate(&format!("{base}/factories/{project}/work"))?;
    s.find("//aside[contains(@class, 'sidebar')]//button[@data-testid='factory-switcher-toggle' and contains(., 'Legacy default')]")?;
    let toggle = "//button[@data-testid='factory-switcher-toggle']";
    let item =
        |id: &str| format!("//button[@data-testid='factory-option'][@data-project-id='{id}']");
    let original = s.current_url()?;
    s.click(toggle)?;
    s.find(&format!("{}[@aria-current='true']", item(project)))?;
    s.click(&item(project))?;
    s.find(&format!("{toggle}[@aria-expanded='false']"))?;
    if s.current_url()? != original {
        return Err("choosing the active factory changed the route".into());
    }
    let other = "a1000000-0000-4000-8000-000000000002";
    s.click(toggle)?;
    s.click(&item(other))?;
    let expected = format!("{base}/factories/{other}/");
    until("other factory board", || {
        Ok(s.current_url()?.starts_with(&expected).then_some(()))
    })?;
    s.find("//aside[contains(@class, 'sidebar')]//button[@data-testid='factory-switcher-toggle' and contains(., 'Model packs')]")?;
    Ok(())
}

fn verify_create_board(s: &Session<'_>, base: &str, project: &str) -> Res<()> {
    let new_board = link("//nav[@aria-label='Boards']", "New board");
    let fill_first_phase = |name| {
        s.fill(&field("Key"), "parity-order")?;
        s.fill(&field("Board name"), name)?;
        s.fill(&field("Phase key"), "inbox")?;
        s.fill(&field("Phase name"), "Parity Inbox")
    };
    s.click(&new_board)?;
    fill_first_phase("Browser order board")?;
    s.click(&button("Add phase"))?;
    let row = "//*[@data-testid='create-board-phases']/li[2]";
    s.fill(&format!("{row}//input[contains(@name,'-key')]"), "finished")?;
    s.fill(
        &format!("{row}//input[contains(@name,'-name')]"),
        "Parity Done",
    )?;
    s.click(&format!("{row}//option[@value='terminal']"))?;
    s.check_narrow_layout()?;
    s.viewport(1200, 900)?;
    s.click(&button("Create board"))?;
    let route = format!("{base}/factories/{project}/boards/parity-order");
    until("new custom board route", || {
        Ok((s.current_url()?.trim_end_matches('?') == route).then_some(()))
    })?;
    let inbox = "//details[@data-phase='inbox']/summary[contains(., 'Parity Inbox')]";
    let done = "//details[@data-phase='finished']/summary[contains(., 'Parity Done')]";
    s.find(inbox)?;
    s.find(done)?;

    s.click(&new_board)?;
    fill_first_phase("Duplicate board")?;
    s.click(&button("Create board"))?;
    s.find("//*[@role='alert'][starts-with(normalize-space(.), 'The board was not created.')]")?;
    s.navigate(&route)?;
    s.find(done)?;
    s.find(&link("//nav[@aria-label='Boards']", "Browser order board"))?;
    Ok(())
}

fn verify_board_removal(http: &Client, s: &Session<'_>, base: &str, project: &str) -> Res<()> {
    let work = format!("{base}/factories/{project}/boards/work/settings");
    let settings = format!("{base}/factories/{project}/boards/parity-order/settings");
    let board = format!("{base}/web/factory/projects/{project}/boards/parity-order");
    let delete = "//*[@data-testid='board-delete']";
    let confirmation = "//*[@data-testid='board-delete-confirm']";
    let submit = "//*[@data-testid='board-delete-submit']";

    s.navigate(&work)?;
    s.find("//*[@data-testid='board-settings-page']")?;
    s.check_narrow_layout()?;
    if s.count(delete)? != 0 {
        return Err("built-in Work offered a delete control".into());
    }
    s.navigate(&settings)?;
    s.click(delete)?;
    s.find(confirmation)?;
    s.click("//*[@data-testid='board-delete-cancel']")?;
    until("canceled deletion confirmation", || {
        Ok((s.count(confirmation)? == 0).then_some(()))
    })?;

    let loaded: Value = http.get(&board).send()?.error_for_status()?.json()?;
    let saved = &loaded["board"];
    http.patch(&board)
        .json(&json!({
            "name": "Updated outside the editor",
            "description": saved["description"],
            "phases": saved["phases"],
            "expectedRevision": saved["revision"]
        }))
        .send()?
        .error_for_status()?;
    s.click(delete)?;
    s.click(submit)?;
    let stale = "//*[@data-testid='board-stale']";
    s.find(stale)?;
    s.click(&format!("{stale}//button"))?;
    s.find("//h1[normalize-space(.)='Updated outside the editor']")?;

    s.click(delete)?;
    s.click(submit)?;
    until("return to a remaining board", || {
        Ok((work_project(&s.current_url()?, base).as_deref() == Some(project)).then_some(()))
    })?;
    s.find(&link("//nav[@aria-label='Workspace']", "Work"))?;
    if http.get(&board).send()?.status().as_u16() != 404
        || s.count(&link(
            "//nav[@aria-label='Boards']",
            "Updated outside the editor",
        ))? != 0
    {
        return Err("deleted board remained available from storage or navigation".into());
    }
    Ok(())
}

fn verify_overview(s: &Session<'_>, project: &str) -> Res<()> {
    s.click(&link("//nav[@aria-label='Workspace']", "Operations"))?;
    s.wait_text("No delivery metrics were recorded for this period.")?;
    load_fixture(&format!(
        r#"UPDATE factory_board_items SET stages='["planning"]'::jsonb,
            stage_history=stage_history || jsonb_build_array(jsonb_build_object('stage','planning','enteredAt',clock_timestamp(),'by','local')),
            sessions='{{"planning":"parity-overview-session"}}'::jsonb, created_at='2025-11-01T00:00:00Z',
            revision=revision+1, updated_at=clock_timestamp(), changed_at=clock_timestamp()
         WHERE org_id='local' AND factory_project_id='{project}' AND stages='["intake"]'::jsonb"#
    ))?;
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    s.find("//*[@data-testid='factory-operations']//h1[normalize-space(.)='Operations']")?;
    s.wait_text("No completions in this period.")?;
    s.find("//div[dt='Median lead time']/dd[@class='unmeasured']")?;
    s.find("//tr[th='Threshold 1']/td[normalize-space(.)='14400']")?;

    let covered = |days: u32| {
        format!(
            "//section[@aria-labelledby='overview-summary-title'][.//div[dt='Completed work items']/dd='0']/p[starts-with(., '{days} days covered')]"
        )
    };
    s.find(&covered(30))?;
    let set_date = |label, digits, expected: &str| -> Res<()> {
        let element = s.find(&field(label))?;
        s.cmd(
            Method::POST,
            &format!("/element/{element}/clear"),
            Some(json!({})),
        )?;
        s.cmd(
            Method::POST,
            &format!("/element/{element}/value"),
            Some(json!({"text": digits})),
        )?;
        let value = s.cmd(
            Method::GET,
            &format!("/element/{element}/property/value"),
            None,
        )?;
        if value != expected {
            return Err(format!("date control {label}: wanted {expected}, got {value}").into());
        }
        Ok(())
    };
    set_date("From", "01032026", "2026-01-03")?;
    set_date("To", "01012026", "2026-01-01")?;
    s.wait_text("From must be on or before To.")?;
    s.find(&format!("{}[@disabled]", button("Apply range")))?;
    set_date("From", "01012026", "2026-01-01")?;
    set_date("To", "01032026", "2026-01-03")?;
    s.click(&button("Apply range"))?;
    s.find(&covered(3))?;
    s.click(&button("Reset range"))?;
    s.find(&covered(30))?;
    Ok(())
}

fn verify_factory_details(http: &Client, s: &Session<'_>, base: &str, project: &str) -> Res<()> {
    let settings = "//nav[@aria-label='Settings sections']";
    let name = field("Factory name");
    let description = field("Description");
    let save = button("Save factory details");
    let persisted = || -> Res<Value> {
        let response: Value = http
            .get(format!("{base}/web/factory/projects/{project}"))
            .send()?
            .error_for_status()?
            .json()?;
        Ok(response["project"].clone())
    };
    let before = persisted()?;
    s.click(&link(settings, "Factory details"))?;
    s.fill(&name, " ")?;
    s.wait_text("Enter a factory name.")?;
    s.find(&format!("{save}[@disabled]"))?;
    s.fill(&name, &"f".repeat(201))?;
    s.wait_text("Factory names can be at most 200 characters.")?;
    s.find(&format!("{save}[@disabled]"))?;
    s.click(&button("Cancel changes"))?;
    let after_cancel = persisted()?;
    if after_cancel["name"] != before["name"]
        || after_cancel["description"] != before["description"]
    {
        return Err("cancel changed the factory details on the server".into());
    }
    s.fill(&name, "  Renamed parity factory  ")?;
    s.fill(&description, " Description persisted from browser ")?;
    s.click(&save)?;
    s.wait_text("Factory details saved.")?;
    let record = persisted()?;
    if record["name"] != "Renamed parity factory"
        || record["description"] != "Description persisted from browser"
    {
        return Err(format!("factory details did not persist after Save: {record}").into());
    }
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    let loaded = s.find(&description)?;
    if s.cmd(
        Method::GET,
        &format!("/element/{loaded}/property/value"),
        None,
    )? != "Description persisted from browser"
    {
        return Err("reloaded editor did not show the saved description".into());
    }
    s.fill(&description, " ")?;
    s.click(&save)?;
    s.wait_text("Factory details saved.")?;
    let record = persisted()?;
    if record["name"] != "Renamed parity factory" || !record["description"].is_null() {
        return Err(format!("clearing the description did not preserve the name: {record}").into());
    }
    Ok(())
}

fn verify_native_settings(http: &Client, s: &Session<'_>, base: &str) -> Res<()> {
    let project = "a1000000-0000-4000-8000-000000000002";
    // The dx client router is mounted under base_path /dioxus; the studio fallback serves
    // the shell for unprefixed paths but the router only matches prefixed ones on origin/main.
    s.navigate(&format!(
        "{base}/dioxus/factories/{project}/settings/preferences"
    ))?;
    verify_wasm(http, s, base)?;
    s.find("//h1[@id='settings-preferences']")?;
    s.click("//select[@id='settings-theme']/option[@value='dark']")?;
    until("dark theme applied by the control", || {
        Ok(s.document_dark()?.then_some(()))
    })?;
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    until("saved dark theme after deep-link reload", || {
        let applied = s.document_dark()?;
        let choice = s.find_css("#settings-theme")?;
        let value = s
            .cmd(Method::GET, &format!("/element/{choice}/property/value"), None)?
            .as_str()
            .ok_or("settings theme value missing")?
            .to_owned();
        Ok((applied && value == "dark").then_some(()))
    })?;
    s.click("//a[normalize-space(.)='Models']")?;
    s.find("//h1[@id='settings-models']")?;
    s.find("//select[@id='settings-model-scope' and not(@disabled)]")?;
    s.find("//code[normalize-space(.)='alpha-oracle/alpha']")?;
    let org_model_visible = s
        .find_all("//code")?
        .iter()
        .map(|id| s.text_content(id))
        .collect::<Res<Vec<_>>>()?
        .iter()
        .any(|t| t == "org-oracle/shared");
    if org_model_visible {
        return Err("organization model appeared in the personal-scope catalog".into());
    }
    model_settings::verify_personal_packs(http, s, base, project)?;
    model_settings::verify_model_packs(http, s, base, project)?;
    verify_memory_settings(s)?;
    verify_factory_details(http, s, base, project)?;
    let errors = s.browser_errors()?;
    if !errors.is_empty() {
        return Err(format!("page errors: {errors:?}").into());
    }
    let image = s.cmd(Method::GET, "/screenshot", None)?;
    let png = base64::engine::general_purpose::STANDARD.decode(
        image
            .as_str()
            .ok_or("Chromium did not return a screenshot")?,
    )?;
    std::fs::write("native-settings.png", png)?;
    println!(
        "PASS: release Wasm, theme reload, separate Factory and personal model packs, and persisted Factory details"
    );
    Ok(())
}

fn verify_memory_settings(s: &Session<'_>) -> Res<()> {
    s.click("//a[normalize-space(.)='Memory']")?;
    s.find("//h1[@id='settings-memory']")?;
    let body = s.find("//body")?;
    if s.rendered_text(&body)?
        .contains("Settings section not found")
    {
        return Err("memory settings section did not resolve".into());
    }
    // The section must resolve (the red baseline died on "Settings section not found").
    s.wait_text("Observational memory settings for this factory.")?;
    let catalog_unavailable = s
        .rendered_text(&body)?
        .contains("Model catalog unavailable");
    if catalog_unavailable {
        s.find("//p[contains(normalize-space(.),'Model catalog unavailable')]")?;
        return Ok(());
    }
    s.find("//div[@class='memory-card']//span[normalize-space(.)='Observe attachments']")?;
    let always = "(//div[@class='memory-card'])[1]//div[@aria-label='Observe attachments']/button[normalize-space(.)='Always observe']";
    s.click(&format!(
        "{always}[@aria-pressed='false' and not(@disabled)]"
    ))?;
    s.find(&format!("{always}[@aria-pressed='true']"))?;
    s.cmd(Method::POST, "/refresh", Some(json!({})))?;
    s.find(&format!("{always}[@aria-pressed='true']"))?;
    Ok(())
}

fn create_intake_rule(s: &Session<'_>, name: &str, event: &str) -> Res<()> {
    s.click(&button("New rule"))?;
    s.fill(&field("Name"), name)?;
    s.click(&field(event))?;
    s.click(&button("Create rule"))?;
    s.wait_text(name)?;
    Ok(())
}

fn intake_rule_names(s: &Session<'_>) -> Res<Vec<String>> {
    s.find_all("//*[@data-testid='intake-route']/strong")?
        .iter()
        .map(|id| s.text_content(id).map(|t| t.trim().to_owned()))
        .collect()
}

fn fixture_db() -> Command {
    let mut command = Command::new("psql");
    command
        .args([DATABASE, "-X", "-q", "-v", "ON_ERROR_STOP=1"])
        .env("PGCONNECT_TIMEOUT", "3")
        .env(
            "PGOPTIONS",
            "-c statement_timeout=5000 -c idle_in_transaction_session_timeout=15000",
        );
    command
}

fn load_fixture(sql: &str) -> Res<()> {
    let status = fixture_db().args(["-c", sql]).status()?;
    if !status.success() {
        return Err(format!("loading browser fixtures failed: {status}").into());
    }
    Ok(())
}

fn verify_work_repair(s: &Session<'_>, base: &str, project: &str) -> Res<()> {
    if !project.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return Err("invalid fixture project".into());
    }
    load_fixture(&format!(
        r#"UPDATE factory_board_phases SET next_phases='["missing"]'::jsonb
        WHERE org_id='local' AND factory_project_id='{project}' AND board_key='work' AND phase_key='intake'"#
    ))?;
    let home = format!("{base}/factories/{project}");
    s.navigate(&home)?;
    let repair = link("//aside", "Repair Work");
    s.find(&repair)?;
    s.find("//p[@class='warning' and contains(., 'targets undefined phase')]")?;
    s.check_narrow_layout()?;
    s.click(&button("Reset to default"))?;
    s.click(&button("Reset"))?;
    s.find(&link("//aside", "Work"))?;
    s.navigate(&home)?;
    s.find(INTAKE)?;
    if s.count(&repair)? != 0 {
        return Err("repair action remained after resetting Work".into());
    }
    Ok(())
}

fn verify_session_start_recovery(http: &Client, s: &Session<'_>, base: &str) -> Res<()> {
    let project: String = serde_json::from_reader(std::io::stdin().lock())?;
    if !is_uuid(&project) {
        return Err("invalid session-start project fixture".into());
    }
    s.block_request("*/api/agent-controller/code/sessions")?;
    s.navigate(&format!("{base}/factories/{project}/new"))?;
    s.find("//*[@role='alert']")?;
    s.find("//*[@data-testid='retry-session-start']")?;
    let current_url = s.current_url()?;
    let draft = current_url
        .rsplit('/')
        .next()
        .filter(|id| id.starts_with("draft-") && id.len() == 38)
        .ok_or("failed start lost its draft session identity")?;
    let expected_error_path = format!("/factories/{project}/user/new/{draft}");
    if !s.current_url()?.ends_with(&expected_error_path) {
        return Err("failed start left the draft route".into());
    }
    let transcript = format!(
        "{base}/api/agent-controller/code/sessions/{draft}/threads/{draft}/messages?perPage=1"
    );
    let missing = http.get(&transcript).send()?;
    if missing.status().as_u16() != 404 {
        return Err(format!(
            "blocked start unexpectedly created a transcript: {}",
            missing.status()
        )
        .into());
    }
    s.clear_blocked_requests()?;
    s.click("//*[@data-testid='retry-session-start']")?;
    until("successful session start", || {
        Ok(s.current_url()?
            .ends_with(&format!("/factories/{project}/user/threads/{draft}"))
            .then_some(()))
    })?;
    let session: Value = http.get(&transcript).send()?.error_for_status()?.json()?;
    if session["messages"] != json!([]) {
        return Err(format!("new session transcript was not empty: {session}").into());
    }
    let route = format!("{base}/factories/{project}/user/threads/{draft}");
    s.navigate(&route)?;
    s.wait_text("No messages in this thread yet.")?;
    let persisted: Value = http.get(&transcript).send()?.error_for_status()?.json()?;
    if persisted["messages"] != json!([]) {
        return Err(format!("session transcript changed after reload: {persisted}").into());
    }
    if !s.browser_errors()?.is_empty() {
        return Err("uncaught browser error during session start recovery".into());
    }
    println!("PASS: recovered a blocked start with Retry, preserving its draft and persisted transcript after reload");
    Ok(())
}

fn verify_session_title(s: &Session<'_>, base: &str) -> Res<()> {
    let root = format!("{base}/factories/a1000000-0000-4000-8000-000000000012/user/threads");
    let url = format!("{root}/parity-title-late-failure");
    let input = "//label[normalize-space(.)='Session title']/input";
    let heading = |title: &str| s.find(&format!("//main//h1[normalize-space(.)='{title}']"));
    s.block_request("*/web/user-sessions/parity-title-late-failure")?;
    s.navigate(&url)?;
    s.find("//p[@role='alert' and contains(.,'Could not load the session title')]")?;
    s.clear_blocked_requests()?;
    s.click(&button("Retry title"))?;
    heading("Fixture title")?;
    s.click(&button("Rename session"))?;
    s.fill(input, "   ")?;
    until("blank title rejected", || {
        Ok(
            (s.count("//button[@disabled and normalize-space(.)='Save title']")? == 1)
                .then_some(()),
        )
    })?;
    s.click(&button("Cancel"))?;
    heading("Fixture title")?;
    s.click(&button("Rename session"))?;
    s.fill(input, "  Manual   rename  ")?;
    s.check_narrow_layout()?;
    s.click(&button("Save title"))?;
    until("failed title save is reported", || {
        Ok((s.count("//p[@role='alert']")? > 0).then_some(()))
    })?;
    heading("Fixture title")?;
    load_fixture("DROP TRIGGER parity_title_fail_session_update ON source_control_sessions; DROP FUNCTION parity_title_fail_session_update();")?;
    s.click(&button("Save title"))?;
    heading("Manual rename")?;
    s.navigate(&url)?;
    heading("Manual rename")?;
    s.navigate(&format!("{root}/parity-title-other-user"))?;
    heading("Fixture title")?;
    if s.count(&button("Rename session"))? != 0 {
        return Err("another user's session exposed title controls".into());
    }
    if !s.browser_errors()?.is_empty() {
        return Err("uncaught browser error during title changes".into());
    }
    println!(
        "PASS: session title lookup retry, validation, cancel, backend save failure recovery, reload and owner visibility"
    );
    Ok(())
}

fn verify_transcript(s: &Session<'_>, base: &str, project: &str) -> Res<()> {
    load_fixture(TRANSCRIPTS)?;
    let wait_page = |first: u32| {
        let expected: Vec<_> = (first..=102)
            .map(|n| format!("Transcript fixture {n:03}"))
            .collect();
        until("ordered transcript page", || {
            let observed = s
                .find_all("//*[contains(concat(' ', normalize-space(@class), ' '), ' transcript ')]//*[contains(concat(' ', normalize-space(@class), ' '), ' message-text ')]")?
                .iter()
                .map(|id| s.text_content(id))
                .collect::<Res<Vec<_>>>()?;
            Ok((observed == expected).then_some(()))
        })
    };
    let route = format!("{base}/factories/{project}/user/threads");
    s.navigate(&format!("{route}/scarlett-parity-transcript"))?;
    wait_page(3)?;
    s.click(&button("Load older messages"))?;
    s.wait_text("No older messages.")?;
    wait_page(1)?;
    s.navigate(&format!("{route}/scarlett-parity-empty-thread"))?;
    s.wait_text("No messages in this thread yet.")?;
    if s.count("//section[@class='transcript']/article")? != 0 {
        return Err("a different thread displayed the previous transcript".into());
    }
    Ok(())
}

fn main() -> Res<()> {
    let (port, shot) = guard()?;
    let session_selector_fixture = if shot.as_deref() == Some("--session-selector-fixture") {
        Some(session_selector::read_fixture()?)
    } else {
        None
    };
    let tool_decision = if shot.as_deref() == Some("--tool-decision-fixture") {
        Some(read_tool_decision_fixture()?)
    } else {
        None
    };
    let base = format!("http://127.0.0.1:{port}");
    let http = Client::builder().no_proxy().timeout(HTTP_TIMEOUT).build()?;

    let driver = start_chromedriver(&http)?;
    let caps = json!({
        "capabilities": {
            "alwaysMatch": {
                "browserName": "chrome",
                "goog:chromeOptions": {
                    "binary": CHROMIUM,
                    "args": [
                        "--headless=new",
                        "--no-sandbox",
                        "--disable-gpu",
                        "--disable-dev-shm-usage",
                        "--no-proxy-server",
                        "--window-size=1200,900"
                    ]
                },
                "goog:loggingPrefs": { "browser": "SEVERE", "performance": "ALL" }
            }
        }
    });
    let created = raw(
        &http,
        Method::POST,
        &format!("{}/session", driver.url),
        Some(caps),
    )?;
    let id = created["sessionId"]
        .as_str()
        .ok_or("session id missing")?
        .to_owned();
    let session = Session {
        http: &http,
        driver: &driver.url,
        id,
        logs: std::cell::RefCell::new(Vec::new()),
    };

    let result = match shot.as_deref() {
        Some("--github-repository-fixture") => verify_github_discovery(&session, &base),
        Some("--gitlab-repository-fixture") => verify_gitlab_discovery(&session, &base),
        Some("--link-repository-fixture") => verify_repository_link(&session, &base),
        Some("--run-decision-fixture") => verify_run_decision(&session, &base),
        Some("--session-title-fixture") => verify_session_title(&session, &base),
        Some("--session-start-fixture") => verify_session_start_recovery(&http, &session, &base),
        Some("--session-selector-fixture") => session_selector::verify(
            &http,
            &session,
            &base,
            session_selector_fixture
                .as_ref()
                .ok_or("missing session selector fixture")?,
        ),
        Some("--repositories-fixture") => verify_repository_inventory(&session, &base),
        Some("--tool-decision-fixture") => verify_tool_decision(
            &session,
            &base,
            tool_decision.as_ref().ok_or("missing tool fixture")?,
        ),
        Some("--native-settings-fixture") => verify_native_settings(&http, &session, &base),
        Some("--native-provider-settings-fixture") => provider_settings::verify_providers(
            &http,
            &session,
            &base,
            "a1000000-0000-4000-8000-000000000002",
        ),
        path => scenario(&http, &session, &base, path),
    };
    if result.is_err() && shot.as_deref() != Some("--tool-decision-fixture") {
        eprintln!("Page URL: {:?}", session.current_url());
        eprintln!("Page view: {:?}", session.page_view());
        eprintln!("Browser errors: {:?}", session.browser_errors());
    }
    let _ = raw(
        &http,
        Method::DELETE,
        &format!("{}/session/{}", driver.url, session.id),
        None,
    );
    result
}
