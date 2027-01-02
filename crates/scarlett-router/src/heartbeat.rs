use crate::benchmark::{Benchmarks, wanted_targets};
use crate::{
    TARGETS,
    net::{MAX_PAGE, SCAN_CONCURRENCY, get},
    valid,
};
use ai_deals_core::{
    book::{Heartbeat, Market, Speeds, speeds},
    domain::{CAP, Millis, ModelId, Score},
};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use scarlett_scrub::elog;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const SPEED_TTL_MS: i64 = 300_000;

pub fn now() -> Millis {
    Millis::new(chrono::Utc::now().timestamp_millis())
}

pub fn affordable(json: &[u8]) -> Result<BTreeSet<String>> {
    let data: Value = serde_json::from_slice(json)?;
    let rows = data["markets"].as_array().context("missing catalog")?;
    Ok(rows
        .iter()
        .filter(|row| row["media_unit"].is_null())
        .filter(|row| {
            let providers = row["providers"].as_array().into_iter().flatten();
            std::iter::once(*row).chain(providers).any(|r| {
                r["best_output_per_1m"]
                    .as_u64()
                    .is_some_and(|p| p <= CAP.get())
            })
        })
        .filter_map(|row| row["model"].as_str().filter(|s| valid(s)))
        .map(String::from)
        .collect())
}

pub fn candidates(catalog: &BTreeSet<String>) -> BTreeSet<&str> {
    TARGETS
        .into_iter()
        .chain(catalog.iter().map(String::as_str))
        .collect()
}

#[derive(Default)]
pub struct SpeedCache(BTreeMap<String, (Millis, Speeds)>);

impl SpeedCache {
    fn due<'a>(&self, at: Millis, models: &BTreeSet<&'a str>) -> Vec<&'a str> {
        models
            .iter()
            .copied()
            .filter(|m| {
                self.0
                    .get(*m)
                    .is_none_or(|(t, _)| !(0..SPEED_TTL_MS).contains(&at.since(*t)))
            })
            .collect()
    }

    fn cached(&self, model: &str, at: Millis) -> Option<&Speeds> {
        self.0
            .get(model)
            .filter(|(t, _)| (0..SPEED_TTL_MS * 3).contains(&at.since(*t)))
            .map(|(_, s)| s)
    }

    async fn refresh(
        &mut self,
        http: &reqwest::Client,
        at: Millis,
        base: &str,
        models: &BTreeSet<&str>,
    ) {
        self.0.retain(|m, _| models.contains(m.as_str()));
        let due = self.due(at, models);
        let urls: Vec<String> = due
            .iter()
            .map(|m| crate::plan::join_base(base, &format!("api/analytics/performance/{m}")))
            .collect();
        let tasks: Vec<_> = urls.into_iter().map(|url| fetch_page(http, url)).collect();
        let pages = stream::iter(tasks)
            .buffered(SCAN_CONCURRENCY)
            .collect::<Vec<_>>()
            .await;
        for (model, page) in due.into_iter().zip(pages) {
            if let Some(parsed) = page.ok().and_then(|p| speeds(&p).ok()) {
                self.0.insert(model.to_owned(), (at, parsed));
            }
        }
    }
}

async fn fetch_page(http: &reqwest::Client, url: String) -> Result<Vec<u8>> {
    Ok(get(http, &url).await?.to_vec())
}

async fn market(
    http: &reqwest::Client,
    model: ModelId,
    score: Score,
    speeds: &Speeds,
    base: &str,
) -> Result<Market> {
    let page = get(
        http,
        &crate::plan::join_base(base, &format!("api/markets/{model}")),
    )
    .await?;
    Ok(Market::parse(model, score, &page, speeds, now())?)
}

async fn fetch_market(
    http: &reqwest::Client,
    model: ModelId,
    score: Score,
    speeds: &Speeds,
    base: &str,
) -> (ModelId, Result<Market>) {
    (
        model.clone(),
        market(http, model, score, speeds, base).await,
    )
}

pub async fn poll(
    http: &reqwest::Client,
    dir: &Path,
    cache: &mut SpeedCache,
    base: &str,
) -> Result<Heartbeat> {
    let path = dir.join("benchmarks.json");
    ensure!(
        tokio::fs::metadata(&path)
            .await
            .context("reading benchmarks")?
            .len()
            <= MAX_PAGE as u64,
        "oversized benchmarks"
    );
    let raw = tokio::fs::read(&path).await.context("reading benchmarks")?;
    ensure!(raw.len() <= MAX_PAGE, "oversized benchmarks");
    let scores = serde_json::from_slice(&raw)?;
    with_scores(http, &scores, cache, base).await
}

pub(crate) async fn with_scores(
    http: &reqwest::Client,
    scores: &Benchmarks,
    cache: &mut SpeedCache,
    base: &str,
) -> Result<Heartbeat> {
    let at = now();
    ensure!(scores.recent(at.get()), "no recent benchmark scores");
    let local = Score::try_from(scores.local_score()?)?;
    let catalog = match get(http, &crate::plan::join_base(base, "api/markets")).await {
        Ok(page) => match affordable(&page) {
            Ok(page) => page,
            Err(e) => {
                elog!("Surplus catalog unreadable: {e:#}");
                BTreeSet::new()
            }
        },
        Err(e) => {
            elog!("Surplus catalog unavailable: {e:#}");
            BTreeSet::new()
        }
    };
    let models = candidates(&catalog);
    let wanted = wanted_targets(scores, local, models.iter().copied());
    let models = wanted.iter().map(|(m, _)| m.as_str()).collect();
    cache.refresh(http, at, base, &models).await;
    let empty = Speeds::new();
    let lookup = now();
    let tasks: Vec<_> = wanted
        .into_iter()
        .map(|(model, score)| {
            let speeds = cache.cached(model.as_str(), lookup).map_or(&empty, |s| s);
            fetch_market(http, model, score, speeds, base)
        })
        .collect();
    let books = stream::iter(tasks)
        .buffered(SCAN_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    let markets = books
        .into_iter()
        .filter_map(|(model, r)| r.inspect_err(|e| elog!("Skipping {model}: {e:#}")).ok())
        .collect();
    Ok(Heartbeat::new(at, local, markets))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ai_deals_core::domain::{SellerId, Tps};

    #[test]
    fn speed_cache_due_and_expiry_boundaries() {
        let base = Millis::new(1_000_000);
        let speeds: Speeds = Speeds::from_iter([(
            SellerId::try_from("s1").unwrap(),
            Tps::measured(100.0, 50).unwrap(),
        )]);
        let mut cache = SpeedCache::default();
        cache.0.insert("glm-5.4".into(), (base, speeds.clone()));
        let models = BTreeSet::from(["glm-5.4"]);
        assert!(cache.cached("glm-5.4", base.after(-1)).is_none());
        assert_eq!(cache.due(base.after(-1), &models), ["glm-5.4"]);
        assert!(
            cache
                .due(Millis::new(base.get() + SPEED_TTL_MS), &models)
                .contains(&"glm-5.4")
        );
        assert!(
            !cache
                .due(Millis::new(base.get() + SPEED_TTL_MS - 1), &models)
                .contains(&"glm-5.4")
        );
        assert_eq!(
            cache.cached("glm-5.4", Millis::new(base.get() + SPEED_TTL_MS * 3 - 1)),
            Some(&speeds)
        );
        assert_eq!(
            cache.cached("glm-5.4", Millis::new(base.get() + SPEED_TTL_MS * 3)),
            None
        );
    }

    #[test]
    fn catalog_admits_text_models_with_any_ask_within_the_cap() {
        let page = serde_json::json!({"markets":[
            {"model":"claude-opus-5","media_unit":null,"best_output_per_1m":3_946_850,
             "providers":[{"best_output_per_1m":50_000}]},
            {"model":"gpt-6-sol","media_unit":null,"best_output_per_1m":50_001},
            {"model":"glm-5.4","media_unit":null,"best_output_per_1m":50_000},
            {"model":"embed","media_unit":"1M tokens","best_output_per_1m":0},
            {"model":"","media_unit":null,"best_output_per_1m":0}
        ]});
        let got = affordable(page.to_string().as_bytes()).unwrap();
        assert_eq!(
            got.iter().map(String::as_str).collect::<Vec<_>>(),
            ["claude-opus-5", "glm-5.4"]
        );
        let all = candidates(&got);
        assert!(all.contains("claude-opus-5") && TARGETS.iter().all(|t| all.contains(t)));
    }
}
