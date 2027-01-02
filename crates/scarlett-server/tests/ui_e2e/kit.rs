use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use rig_reqwest::reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::e2e_support::Provider;
use crate::ui_support::{ServerOptions, Support, ELEMENT};

pub const GHOST: &str = "00000000-0000-4000-8000-00000000dead";
const WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

const RECORDER: &str = r#"(() => {
  if (window.__reqs) return;
  window.__reqs = [];
  const original = window.fetch.bind(window);
  window.fetch = async (input, init) => {
    const url = String((input && input.url) || input);
    const method = String((init && init.method) || (input && input.method) || 'GET').toUpperCase();
    const record = { method, url, status: null };
    window.__reqs.push(record);
    const rule = JSON.parse(window.sessionStorage.getItem('__fail') || 'null');
    if (rule && url.includes(rule.part)) {
      record.status = rule.status;
      return new Response(JSON.stringify({ error: 'injected failure' }), {
        status: rule.status,
        headers: { 'content-type': 'application/json' },
      });
    }
    try {
      const response = await original(input, init);
      record.status = response.status;
      if (url.includes('/install/finish')) window.sessionStorage.setItem('__finish', await response.clone().text());
      return response;
    } catch (error) {
      record.status = 0;
      throw error;
    }
  };
})()"#;

pub struct World {
    pub ui: Support,
    pub provider: Provider,
    pub pool: sqlx::PgPool,
    pub project: Uuid,
    pub empty: Uuid,
    pub other: Uuid,
    pub ids: HashMap<String, String>,
    pub shots: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub status: Option<u64>,
}

impl Request {
    pub fn is_api(&self) -> bool {
        self.url.contains("/api/") || self.url.contains("/web/")
    }

    pub fn is_bad(&self) -> bool {
        self.status.is_some_and(|s| s == 0 || s >= 400)
    }

    pub fn describe(&self) -> String {
        format!("{} {} -> {:?}", self.method, self.url, self.status)
    }
}

pub async fn until<T, F, Fut>(what: &str, mut probe: F) -> anyhow::Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = anyhow::Result<Option<T>>>,
{
    let deadline = Instant::now() + WAIT;
    let mut last = String::new();
    loop {
        match probe().await {
            Ok(Some(value)) => return Ok(value),
            Ok(None) => {}
            Err(error) => last = format!("{error:#}"),
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {last}"
        );
        tokio::time::sleep(POLL).await;
    }
}

pub fn xlit(text: &str) -> String {
    assert!(
        !text.contains('\''),
        "xpath literal must not contain a quote"
    );
    format!("'{text}'")
}

pub fn button(name: &str) -> String {
    let q = xlit(name);
    format!("//button[normalize-space(.)={q} or @aria-label={q}]")
}

pub fn labelled(label: &str) -> String {
    let q = xlit(label);
    format!(
        "//*[self::input or self::textarea or self::select][@aria-label={q} or @id=//label[normalize-space(.)={q}]/@for or ancestor::label[starts-with(normalize-space(.),{q})]]"
    )
}

pub fn testid(id: &str) -> String {
    format!("//*[@data-testid={}]", xlit(id))
}

pub const INSTALL_TOKEN: &str = "e2e-install-token";

impl World {
    pub async fn start() -> anyhow::Result<Self> {
        let mut world = Self::start_bare().await?;
        world.project = world.seed_project("E2E Alpha").await?;
        world.empty = world.seed_project("E2E Empty").await?;
        world.other = world.seed_project("E2E Beta").await?;
        Ok(world)
    }

    pub async fn start_bare() -> anyhow::Result<Self> {
        Self::start_configured(Vec::new()).await
    }

    pub async fn start_configured(extra_env: Vec<(String, String)>) -> anyhow::Result<Self> {
        Self::start_options(false, extra_env).await
    }

    pub async fn start_with_fleet() -> anyhow::Result<Self> {
        let mut world = Self::start_options(true, Vec::new()).await?;
        world.project = world.seed_project("E2E Alpha").await?;
        Ok(world)
    }

    async fn start_options(fleet: bool, extra_env: Vec<(String, String)>) -> anyhow::Result<Self> {
        let shots = std::env::var_os("SCARLETT_E2E_SHOTS")
            .map(PathBuf::from)
            .context("set SCARLETT_E2E_SHOTS to a directory outside /tmp for the screenshots")?;
        anyhow::ensure!(
            !shots.starts_with("/tmp"),
            "SCARLETT_E2E_SHOTS must not be under /tmp"
        );
        std::fs::create_dir_all(&shots)?;
        let provider = Provider::start().await?;
        let settings = shots.join("run-api-settings.toml");
        std::fs::write(
            &settings,
            "[server.sandbox.providers.docker]\nenabled = true\n",
        )?;
        let provider_origin = provider.base().trim_end_matches("/v1").to_owned();
        let env = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        let mut fleet_env = Vec::new();
        if fleet {
            let root = shots.join("fleet-workspace");
            std::fs::create_dir_all(&root)?;
            let config = shots.join("fleet-config.json");
            let value = json!({
                "active": true,
                "policy": {"globalCap": 4, "solLowAutoRatio": 99,
                    "budgets": {"builds": 8, "gpuSlots": 4, "memoryBytes": 9000, "diskBytes": 9000}},
                "lanes": [{
                    "key": "lane", "projectId": "p1", "projectName": "Project One",
                    "projectPrefix": "P", "modelPrefix": "ai-deals/auto", "repoId": "repo1",
                    "ownerId": "owner1", "owner": "Owner", "actor": "actor",
                    "workspaceRoot": root, "checkout": root, "stateFile": root.join("state.json"),
                    "gpuSlots": 2, "maxActive": 4, "maxParked": 4,
                    "pressure": {"lowDiskBytes": 100, "lowMemoryBytes": 200, "sampleIntervalSecs": 5, "maxAgeSecs": 15},
                    "routes": [{"role": "work", "provider": "ai-deals", "model": "auto", "providerFundingScope": "billing-main",
                        "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1000, "diskBytes": 2000}}]
                }]
            });
            std::fs::write(&config, value.to_string())?;
            fleet_env.push((
                "SCARLETT_FLEET_CONFIG".to_owned(),
                config.to_string_lossy().into_owned(),
            ));
        }
        let mut options = ServerOptions {
            extra_env: vec![
                env("SCARLETT_TURN_PROVIDER_URL", provider.base()),
                env("SCARLETT_TURN_PROVIDER_KEY", "scripted"),
                env("SCARLETT_TURN_MODEL", "scripted"),
                env("SCARLETT_RUN_API_SETTINGS", &settings.to_string_lossy()),
                env("SCARLETT_BUILTIN_MCP_ENABLED", "true"),
                env("SCARLETT_INSTALL_TOKEN", INSTALL_TOKEN),
                env("SCARLETT_INSTALL_GITHUB_API_BASE_URL", &provider_origin),
                env("SCARLETT_INSTALL_OPENAI_BASE_URL", &provider_origin),
                env(
                    "SCARLETT_INSTALL_STORAGE_DIR",
                    &shots.join("install").to_string_lossy(),
                ),
            ],
            port: None,
        };
        options.extra_env.extend(fleet_env);
        options.extra_env.extend(extra_env);
        let ui = Support::with_server_options((1280, 900), options).await?;
        ui.cdp(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": RECORDER}),
        )
        .await?;
        let pool = sqlx::PgPool::connect(ui.database_url()).await?;
        Ok(Self {
            ui,
            provider,
            pool,
            project: Uuid::nil(),
            empty: Uuid::nil(),
            other: Uuid::nil(),
            ids: HashMap::new(),
            shots,
        })
    }

    pub async fn seed_project(&self, name: &str) -> anyhow::Result<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
             VALUES ($1, 'local', 'local', $2, now(), now())",
        )
        .bind(id)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    pub async fn api(
        &self,
        method: &str,
        project: Option<Uuid>,
        path: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<(u16, Value)> {
        let base = self.ui.base();
        let mut request = self
            .ui
            .client()
            .request(method.parse()?, format!("{base}{path}"))
            .header("accept", "application/json")
            .header("origin", base)
            .header("sec-fetch-site", "same-origin");
        if let Some(project) = project {
            request = request.header("x-scarlett-project", project.to_string());
        }
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let response = request.send().await?;
        let status = response.status().as_u16();
        let text = response.text().await?;
        Ok((
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        ))
    }

    pub async fn goto(&self, path: &str) -> anyhow::Result<()> {
        self.ui.go(&format!("{}{path}", self.ui.base())).await
    }

    pub async fn reload(&self) -> anyhow::Result<()> {
        self.ui.command(Method::POST, "/refresh", json!({})).await?;
        Ok(())
    }

    pub async fn path(&self) -> anyhow::Result<String> {
        let url = self.ui.command(Method::GET, "/url", Value::Null).await?;
        let url = url.as_str().unwrap_or_default();
        Ok(url.strip_prefix(self.ui.base()).unwrap_or(url).to_owned())
    }

    pub async fn body_text(&self) -> anyhow::Result<String> {
        let text = self
            .ui
            .evaluate("document.body ? document.body.innerText : ''")
            .await?;
        Ok(text.as_str().unwrap_or_default().to_owned())
    }

    pub async fn wait_text(&self, needle: &str) -> anyhow::Result<()> {
        until(&format!("page text {needle:?}"), || async move {
            Ok(self.body_text().await?.contains(needle).then_some(()))
        })
        .await
    }

    pub async fn wait_no_text(&self, needle: &str) -> anyhow::Result<()> {
        until(&format!("page text {needle:?} to go away"), || async move {
            Ok((!self.body_text().await?.contains(needle)).then_some(()))
        })
        .await
    }

    pub async fn wait_path(&self, part: &str) -> anyhow::Result<()> {
        until(&format!("address containing {part}"), || async move {
            Ok(self.path().await?.contains(part).then_some(()))
        })
        .await
    }

    pub async fn elements(&self, xpath: &str) -> anyhow::Result<Vec<String>> {
        let found = self
            .ui
            .command(
                Method::POST,
                "/elements",
                json!({"using": "xpath", "value": xpath}),
            )
            .await?;
        Ok(found
            .as_array()
            .map(|all| {
                all.iter()
                    .filter_map(|e| e[ELEMENT].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default())
    }

    pub async fn count(&self, xpath: &str) -> anyhow::Result<usize> {
        Ok(self.elements(xpath).await?.len())
    }

    pub async fn find(&self, xpath: &str) -> anyhow::Result<String> {
        until(xpath, || async move {
            Ok(self.elements(xpath).await?.into_iter().next())
        })
        .await
    }

    pub async fn gone(&self, xpath: &str) -> anyhow::Result<()> {
        until(&format!("{xpath} to disappear"), || async move {
            Ok((self.count(xpath).await? == 0).then_some(()))
        })
        .await
    }

    pub async fn click(&self, xpath: &str) -> anyhow::Result<()> {
        until(&format!("click {xpath}"), || async move {
            let Some(id) = self.elements(xpath).await?.into_iter().next() else {
                return Ok(None);
            };
            match self
                .ui
                .command(Method::POST, &format!("/element/{id}/click"), json!({}))
                .await
            {
                Ok(_) => Ok(Some(())),
                Err(error)
                    if format!("{error:#}").contains("stale")
                        || format!("{error:#}").contains("not interactable")
                        || format!("{error:#}").contains("intercepted") =>
                {
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        })
        .await
    }

    pub async fn double_click(&self, xpath: &str) -> anyhow::Result<()> {
        let id = self.find(xpath).await?;
        let mut origin = serde_json::Map::new();
        origin.insert(ELEMENT.to_owned(), Value::String(id.clone()));
        let key = |kind: &str| json!({"type": kind, "button": 0});
        self.ui
            .command(
                Method::POST,
                "/actions",
                json!({"actions": [{
                "type": "pointer", "id": "mouse", "parameters": {"pointerType": "mouse"},
                "actions": [
                    {"type": "pointerMove", "duration": 0, "x": 0, "y": 0, "origin": origin},
                    key("pointerDown"), key("pointerUp"), key("pointerDown"), key("pointerUp")
                ]}]}),
            )
            .await?;
        self.ui
            .command(Method::DELETE, "/actions", Value::Null)
            .await?;
        Ok(())
    }

    pub async fn fill(&self, xpath: &str, text: &str) -> anyhow::Result<()> {
        let id = self.find(xpath).await?;
        self.ui
            .command(Method::POST, &format!("/element/{id}/click"), json!({}))
            .await?;
        self.ui
            .command(
                Method::POST,
                &format!("/element/{id}/value"),
                json!({"text": format!("\u{e009}a\u{e000}\u{e003}{text}")}),
            )
            .await?;
        until(&format!("field {xpath} to hold its text"), || async move {
            Ok((self.value(xpath).await? == text).then_some(()))
        })
        .await
    }

    pub async fn value(&self, xpath: &str) -> anyhow::Result<String> {
        let id = self.find(xpath).await?;
        let value = self
            .ui
            .command(
                Method::GET,
                &format!("/element/{id}/property/value"),
                Value::Null,
            )
            .await?;
        Ok(value.as_str().unwrap_or_default().to_owned())
    }

    pub async fn text_of(&self, xpath: &str) -> anyhow::Result<String> {
        let id = self.find(xpath).await?;
        let value = self
            .ui
            .command(
                Method::GET,
                &format!("/element/{id}/property/innerText"),
                Value::Null,
            )
            .await?;
        Ok(value.as_str().unwrap_or_default().to_owned())
    }

    pub async fn attribute(&self, xpath: &str, name: &str) -> anyhow::Result<Option<String>> {
        let id = self.find(xpath).await?;
        let value = self
            .ui
            .command(
                Method::GET,
                &format!("/element/{id}/attribute/{name}"),
                Value::Null,
            )
            .await?;
        Ok(value.as_str().map(str::to_owned))
    }

    pub async fn block(&self, pattern: &str) -> anyhow::Result<()> {
        self.ui.cdp("Network.enable", json!({})).await?;
        self.ui
            .cdp("Network.setBlockedURLs", json!({"urls": [pattern]}))
            .await?;
        Ok(())
    }

    pub async fn fail(&self, url_part: &str, status: u16) -> anyhow::Result<()> {
        let rule = json!({"part": url_part, "status": status}).to_string();
        self.ui
            .evaluate(&format!(
                "window.sessionStorage.setItem('__fail', {})",
                json!(rule)
            ))
            .await?;
        Ok(())
    }

    pub async fn heal(&self) -> anyhow::Result<()> {
        self.ui
            .evaluate("window.sessionStorage.removeItem('__fail')")
            .await?;
        Ok(())
    }

    pub async fn unblock(&self) -> anyhow::Result<()> {
        self.ui
            .cdp("Network.setBlockedURLs", json!({"urls": []}))
            .await?;
        Ok(())
    }

    pub async fn requests(&self) -> anyhow::Result<Vec<Request>> {
        let all = self.ui.evaluate("window.__reqs || []").await?;
        Ok(all
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| Request {
                method: r["method"].as_str().unwrap_or("GET").to_owned(),
                url: r["url"].as_str().unwrap_or_default().to_owned(),
                status: r["status"].as_u64(),
            })
            .collect())
    }

    pub async fn mark(&self) -> anyhow::Result<usize> {
        Ok(self.requests().await?.len())
    }

    pub async fn since(&self, mark: usize) -> anyhow::Result<Vec<Request>> {
        Ok(self.requests().await?.into_iter().skip(mark).collect())
    }

    pub async fn sent(&self, mark: usize, method: &str, url_part: &str) -> anyhow::Result<usize> {
        Ok(self
            .since(mark)
            .await?
            .iter()
            .filter(|r| r.method == method && r.url.contains(url_part))
            .count())
    }

    pub async fn settled(&self) -> anyhow::Result<()> {
        let script = "(() => {\
            if (document.readyState !== 'complete') return false;\
            const m = document.querySelector('main') || document.body;\
            if (!m || !m.innerText.trim()) return false;\
            if ((window.__reqs || []).some(r => r.status === null && (r.url.includes('/api/') || r.url.includes('/web/')) && !r.url.includes('/events') && !r.url.includes('/stream') && !r.url.includes('/attach'))) return false;\
            return ![...document.querySelectorAll('[role=status],[aria-busy=true]')].some(e =>\
              e.getAttribute('aria-busy') === 'true' || /^(Loading|Opening|Saving|Starting|Connecting)/.test(e.innerText.trim()));\
        })()";
        until("the page to finish loading", || async move {
            Ok(self
                .ui
                .evaluate(script)
                .await?
                .as_bool()
                .unwrap_or(false)
                .then_some(()))
        })
        .await
    }

    pub async fn shot(&self, name: &str) -> anyhow::Result<()> {
        self.ui.screenshot(&self.shots, name).await?;
        Ok(())
    }

    pub fn seed(&self, key: &str) -> anyhow::Result<String> {
        self.ids
            .get(key)
            .cloned()
            .with_context(|| format!("seed {key} is missing"))
    }
}
