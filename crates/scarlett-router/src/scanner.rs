use ai_deals_core::domain::BASELINE_MODEL;
use anyhow::{Result, bail};
use chrono::{Local, Utc};
use futures_util::{StreamExt, stream};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
    time::Duration,
};

use crate::{
    FLOOR, LUNA, TARGETS, beats_local,
    benchmark::{self, Benchmarks, slug},
    markets::{self, FEEDS, Price, Quote, SI},
    net::{SCAN_CONCURRENCY, get, load, save},
    source,
};
use scarlett_scrub as scrub;

pub const HOT: [&str; 7] = [
    "deepseek-v4.1-flash-1214",
    "glm-5.4",
    "kimi-k3.1-pro",
    "gpt-6.2-sol",
    "gpt-6.1-sol",
    "gpt-6-sol",
    "minimax-m4",
];

pub type Active = BTreeMap<String, Price>;
pub type Updates = tokio::sync::watch::Sender<Arc<Benchmarks>>;

const MAX_LOCK_ATTEMPTS: u32 = 240;
const LOCK_RETRY: Duration = Duration::from_millis(250);

#[derive(Serialize, Deserialize)]
pub struct Deal {
    #[serde(flatten)]
    pub quote: Quote,
    pub score: f64,
    pub effort: String,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub checked: String,
    pub deals: BTreeMap<String, Deal>,
    pub above_limit: BTreeMap<String, Price>,
    pub errors: Vec<String>,
    #[serde(default)]
    pub capacity: BTreeMap<String, u64>,
}

#[derive(Default)]
pub struct Scan {
    snapshot: Snapshot,
    failed: BTreeSet<String>,
    books: BTreeSet<String>,
    text: BTreeSet<String>,
    quotes: BTreeMap<String, Quote>,
}

impl Scan {
    async fn collect(&mut self, http: &Client, previous: &Active) {
        self.books.extend(HOT.map(String::from));
        self.books.extend(
            previous
                .keys()
                .filter_map(|s| s.strip_prefix("surplus/"))
                .map(String::from),
        );
        let mut feeds = stream::iter(FEEDS)
            .map(|(src, url)| async move { (src, markets::fetch(http, src, url).await) })
            .buffered(SCAN_CONCURRENCY);
        while let Some((source, result)) = feeds.next().await {
            match result {
                Ok(list) => {
                    self.books.extend(list.books);
                    self.text.extend(list.text);
                    self.quotes.extend(
                        list.offers
                            .into_iter()
                            .map(|(id, q)| (format!("{source}/{id}"), q)),
                    );
                }
                Err(e) => {
                    self.snapshot
                        .errors
                        .push(scrub::line(&format!("{source}: {e:#}")));
                    let prefix = format!("{source}/");
                    for key in previous.keys().filter(|s| s.starts_with(&prefix)) {
                        self.failed.insert(key.to_owned());
                    }
                }
            }
        }
    }

    async fn check_books(&mut self, http: &Client, bench: &Benchmarks) {
        let eligible = self.books.iter().filter(|id| bench.qualify(id).is_some());
        let mut results = stream::iter(eligible)
            .map(|id| async move {
                let result = get(http, &format!("{SI}/{id}"))
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|page| {
                        markets::book(id, str::from_utf8(&page)?, Utc::now().timestamp_millis())
                    });
                (id, result)
            })
            .buffered(SCAN_CONCURRENCY);
        while let Some((id, result)) = results.next().await {
            let key = format!("surplus/{id}");
            match result {
                Ok(quote) => {
                    self.failed.remove(&key);
                    if let Some(q) = quote {
                        self.quotes.insert(key, q);
                    }
                }
                Err(e) => {
                    self.snapshot
                        .errors
                        .push(scrub::line(&format!("{id}: {e:#}")));
                    self.failed.insert(key);
                }
            }
        }
    }

    async fn run(
        http: &Client,
        previous: &Active,
        cache: Benchmarks,
        updates: Option<&Updates>,
    ) -> Result<(Self, Option<Arc<Benchmarks>>)> {
        let mut scan = Scan::default();
        scan.collect(http, previous).await;
        let keys = scan
            .books
            .iter()
            .map(|m| slug(m))
            .chain(scan.quotes.values().map(|q| slug(&q.identity)))
            .chain([slug(BASELINE_MODEL), slug(LUNA)])
            .chain(TARGETS.iter().map(|m| slug(m)))
            .chain(scan.text.iter().map(|m| slug(m)))
            .collect();
        let (bench, changed) =
            benchmark::lookup(http, cache, keys, &mut scan.snapshot.errors).await?;
        let local = bench.local_score()?;
        let bench = Arc::new(bench);
        if let Some(tx) = updates {
            tx.send_replace(Arc::clone(&bench));
        }
        scan.check_books(http, &bench).await;
        for (id, quote) in std::mem::take(&mut scan.quotes) {
            if let Some((provider, model)) = id.split_once('/')
                && let Some(source) = source(model)
                && provider == source.provider
                && let Some(price) = quote.price.micros()
            {
                scan.snapshot.capacity.insert(model.to_owned(), price);
            }
            match classify_quote(&quote, &bench, local) {
                QuoteClass::Deal { score, effort } => {
                    scan.snapshot.deals.insert(
                        id,
                        Deal {
                            quote,
                            score,
                            effort,
                        },
                    );
                }
                QuoteClass::AboveLimit => {
                    scan.snapshot
                        .above_limit
                        .insert(quote.identity, quote.price);
                }
                QuoteClass::Skip => {}
            }
        }
        scan.snapshot.checked = Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        Ok((scan, changed.then_some(bench)))
    }

    fn persist(&self, dir: &Path, previous: &Active) -> Result<()> {
        save(dir, "offers.json", &self.snapshot)?;
        let (active, _) = notify_split(&self.snapshot.deals, previous, &self.failed);
        save(dir, "notified.json", &active)?;
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
pub enum QuoteClass {
    Deal { score: f64, effort: String },
    AboveLimit,
    Skip,
}

pub fn classify_quote(quote: &Quote, bench: &Benchmarks, local: f64) -> QuoteClass {
    let Some(entry) = bench
        .qualify(&quote.identity)
        .filter(|s| s.score >= FLOOR)
        .filter(|s| beats_local(s.score, local))
    else {
        return QuoteClass::Skip;
    };
    if quote.price.affordable() {
        QuoteClass::Deal {
            score: entry.score,
            effort: entry.effort.clone(),
        }
    } else if HOT.contains(&quote.identity.as_str()) {
        QuoteClass::AboveLimit
    } else {
        QuoteClass::Skip
    }
}

pub fn notify_split<'a>(
    deals: &'a BTreeMap<String, Deal>,
    previous: &Active,
    failed: &BTreeSet<String>,
) -> (Active, Vec<(&'a String, &'a Deal)>) {
    let mut active = Active::new();
    let mut notified = Vec::new();
    for (id, deal) in deals {
        let price = &deal.quote.price;
        if let Some(old) = previous.get(id).filter(|old| !price.dropped(old)) {
            active.insert(id.clone(), old.clone());
        } else {
            notified.push((id, deal));
            active.insert(id.clone(), price.clone());
        }
    }
    for (id, price) in previous {
        if failed.contains(id) {
            active.entry(id.clone()).or_insert(price.clone());
        }
    }
    (active, notified)
}

async fn acquire_lock(dir: &Path) -> Result<std::fs::File> {
    let lock = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join("scan.lock"))
        .await?
        .into_std()
        .await;
    for attempt in 0..MAX_LOCK_ATTEMPTS {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(std::fs::TryLockError::WouldBlock) => {
                tokio::time::sleep(LOCK_RETRY).await;
                if attempt + 1 == MAX_LOCK_ATTEMPTS {
                    break;
                }
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    bail!("timed out waiting for scan lock after 60 seconds")
}

pub async fn scan_once(http: &Client, dir: &Path, updates: Option<&Updates>) -> Result<Snapshot> {
    let lock = acquire_lock(dir).await?;
    let dir = dir.to_owned();
    let (dir, previous, cache) = tokio::task::spawn_blocking(move || -> Result<_> {
        let previous = load(&dir, "notified.json")?;
        let cache = load(&dir, "benchmarks.json")?;
        Ok((dir, previous, cache))
    })
    .await??;
    let (scan, changed) = Scan::run(http, &previous, cache, updates).await?;
    tokio::task::spawn_blocking(move || -> Result<Snapshot> {
        let _lock = lock;
        if let Some(scores) = changed {
            save(&dir, "benchmarks.json", scores.as_ref())?;
        }
        scan.persist(&dir, &previous)?;
        Ok(scan.snapshot)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn quote(identity: &str, price: &str) -> Quote {
        serde_json::from_value(json!({
            "identity": identity,
            "price": price,
            "route": "r",
            "url": "u",
        }))
        .unwrap()
    }

    fn price(value: &str) -> Price {
        serde_json::from_value(json!(value)).unwrap()
    }

    fn bench(score: f64) -> Benchmarks {
        serde_json::from_str(&format!(
            r#"{{"updated":0.0,"scores":{{"glm-5-4":{{"score":{score},"effort":"max","name":"GLM-5.4","creator":"zhipu"}}}}}}"#
        ))
        .unwrap()
    }

    fn deal(identity: &str, price: &str, score: f64) -> Deal {
        Deal {
            quote: quote(identity, price),
            score,
            effort: "max".into(),
        }
    }

    #[test]
    fn quote_qualification_needs_floor_beats_local_and_budget() {
        let strong = bench(37.2);
        assert!(matches!(
            classify_quote(&quote("glm-5.4", "0.02"), &strong, 24.0),
            QuoteClass::Deal { score, effort } if score == 37.2 && effort == "max"
        ));
        assert!(matches!(
            classify_quote(&quote("glm-5.4", "6"), &strong, 24.0),
            QuoteClass::AboveLimit
        ));
        assert!(matches!(
            classify_quote(&quote("other-model", "0.02"), &strong, 24.0),
            QuoteClass::Skip
        ));
        assert!(matches!(
            classify_quote(&quote("glm-5.4", "0.02"), &bench(34.9), 24.0),
            QuoteClass::Skip
        ));
        assert!(matches!(
            classify_quote(&quote("glm-5.4", "0.02"), &strong, 37.2),
            QuoteClass::Skip
        ));
        assert!(matches!(
            classify_quote(&quote("minimax-m4", "6"), &strong, 24.0),
            QuoteClass::Skip
        ));
    }

    #[test]
    fn notify_diff_notifies_drops_retains_rest_and_recovers_failed() {
        let mut deals = BTreeMap::new();
        deals.insert("surplus/a".to_string(), deal("glm-5.4", "0.03", 40.0));
        deals.insert("surplus/b".to_string(), deal("glm-5.4", "0.04", 38.0));
        deals.insert("surplus/d".to_string(), deal("glm-5.4", "0.031", 38.0));
        let mut previous = Active::new();
        previous.insert("surplus/a".to_string(), price("0.04"));
        previous.insert("surplus/b".to_string(), price("0.04"));
        previous.insert("surplus/c".to_string(), price("0.05"));
        previous.insert("surplus/d".to_string(), price("0.04"));
        previous.insert("surplus/e".to_string(), price("0.02"));
        let failed: BTreeSet<String> = ["surplus/c".to_string()].into_iter().collect();
        let (active, notified) = notify_split(&deals, &previous, &failed);
        let notified: Vec<&str> = notified.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(notified, ["surplus/a"]);
        assert_eq!(active["surplus/a"], price("0.03"));
        assert_eq!(active["surplus/b"], price("0.04"));
        assert_eq!(active["surplus/d"], price("0.04"));
        assert_eq!(active["surplus/c"], price("0.05"));
        assert!(!active.contains_key("surplus/e"));
    }
}
