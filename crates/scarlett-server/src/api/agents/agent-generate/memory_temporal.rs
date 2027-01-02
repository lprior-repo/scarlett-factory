use super::{DateTime, Utc, Value, json, stamp, token_estimate};
use sha2::{Digest, Sha256};
use chrono::{FixedOffset, Offset};
use scarlett_runtime::observation::observe::{
    observer_datetime::{ObserverZone, process_zone},
    temporal::{TemporalMessage, plan_temporal_gap},
};

pub(super) struct Input {
    pub id: String,
    pub part_ms: Option<i64>,
    pub inserted: bool,
    pub recalled: bool,
    pub boundary: Option<usize>,
}

pub(super) fn prepare(input: &Value, history: &mut Vec<Value>, fallback_id: &str) -> Input {
    let message = input["messages"]
        .as_array()
        .and_then(|messages| messages.last());
    let id = message
        .and_then(|m| m["id"].as_str())
        .filter(|id| !id.is_empty())
        .map_or_else(|| fallback_id.to_owned(), str::to_owned);
    let part_ms = message
        .and_then(|m| m["content"].as_array())
        .and_then(|parts| {
            parts.iter().find_map(|part| {
                part.pointer("/providerOptions/scarlett/createdAt")?
                    .as_i64()
            })
        });
    let mut input = Input {
        recalled: history.iter().any(|m| m["id"] == id),
        id,
        part_ms,
        inserted: false,
        boundary: None,
    };
    if !input.recalled
        && let Some(marker) = reminder(&input, history, Utc::now().timestamp_millis())
    {
        input.boundary = history.iter().rposition(|m| m["role"] == "assistant");
        history.push(marker);
        input.inserted = true;
    }
    input
}

fn reminder(input: &Input, history: &[Value], now: i64) -> Option<Value> {
    let previous = history.iter().rposition(|msg| {
        !msg["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("__temporal_"))
    })?;
    let mut messages = Vec::new();
    for (index, msg) in history.iter().enumerate() {
        let id = msg["id"].as_str()?;
        if index != previous && !id.starts_with("__temporal_") {
            continue;
        }
        let content = &msg["content"];
        let metadata = &content["metadata"];
        messages.push(TemporalMessage {
            id: id.to_owned(),
            created_at_ms: DateTime::parse_from_rfc3339(msg["createdAt"].as_str()?)
                .ok()?
                .timestamp_millis() as f64,
            part_created_at_ms: content["parts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p["createdAt"].as_f64())
                .collect(),
            metadata: metadata
                .pointer("/signal/metadata")
                .unwrap_or(metadata)
                .clone(),
        });
    }
    messages.push(TemporalMessage {
        id: input.id.clone(),
        created_at_ms: input.part_ms.unwrap_or(now) as f64,
        part_created_at_ms: Vec::new(),
        metadata: Value::Null,
    });
    let gap = plan_temporal_gap(&messages, messages.last()?, &|ms| {
        format_time(ms as i64, process_zone())
    })?;
    let id = format!("{}{:x}", gap.id_prefix, Sha256::digest(input.id.as_bytes()));
    let at = DateTime::from_timestamp_millis(gap.created_at_ms as i64)?;
    let accepted = DateTime::from_timestamp_millis(gap.accepted_at_ms as i64)?;
    let signal = json!({"id":id,"type":gap.signal_type,"tagName":gap.tag_name,"createdAt":stamp(at).1,"acceptedAt":stamp(accepted).1,"attributes":gap.attributes,"metadata":gap.metadata});
    let estimate = token_estimate("text", &gap.contents);
    Some(
        json!({"id":id,"role":"signal","type":gap.tag_name,"createdAt":stamp(at).1,
       "content":{"format":2,"metadata":{"signal":signal},
         "parts":[{"type":"text","text":gap.contents,"createdAt":at.timestamp_millis(),"providerMetadata":{"scarlett":{"tokenEstimate":estimate}}}]}}),
    )
}

fn format_time(ms: i64, zone: ObserverZone) -> String {
    let Some(utc) = DateTime::from_timestamp_millis(ms) else {
        return "Invalid Date".into();
    };
    let (offset, name) = match zone {
        ObserverZone::Named(tz) => {
            let local = utc.with_timezone(&tz);
            let name = match tz.name() {
                "Etc/GMT" | "Etc/UTC" | "GMT" | "UCT" | "Zulu" => "UTC".to_owned(),
                "America/Adak" | "America/Atka" | "US/Aleutian" => {
                    if local.offset().fix().local_minus_utc() == -36000 {
                        "HAST"
                    } else {
                        "HADT"
                    }
                    .to_owned()
                }
                "America/Havana" | "Cuba" => String::new(),
                _ => local.format("%Z").to_string(),
            };
            (local.offset().fix(), name)
        }
        ObserverZone::Fixed(seconds) => (
            FixedOffset::east_opt(seconds).unwrap_or_else(|| Utc.fix()),
            String::new(),
        ),
    };
    let zone = match name.as_str() {
        "UTC" | "EST" | "EDT" | "CST" | "CDT" | "MST" | "MDT" | "PST" | "PDT" | "AKST" | "AKDT"
        | "HST" | "HAST" | "HADT" | "AST" | "ADT"
            if offset.local_minus_utc() <= 0 =>
        {
            name
        }
        _ if offset.local_minus_utc() == 0 => "GMT".to_owned(),
        _ => {
            let minutes = offset.local_minus_utc() / 60;
            let mut label = format!(
                "GMT{}{}",
                if minutes < 0 { "-" } else { "+" },
                minutes.unsigned_abs() / 60
            );
            if minutes % 60 != 0 {
                label.push_str(&format!(":{:02}", minutes.unsigned_abs() % 60));
            }
            label
        }
    };
    format!(
        "{} {zone}",
        utc.with_timezone(&offset).format("%m/%d/%Y, %-I:%M %p")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_shipped_en_us_short_timezones() -> Result<(), Box<dyn std::error::Error>> {
        for line in include_str!("../../../../tests/fixtures/temporal-timestamps.tsv").lines() {
            let (zone, rest) = line.split_once('\t').ok_or("missing zone")?;
            let (ms, expected) = rest.split_once('\t').ok_or("missing time")?;
            assert_eq!(
                format_time(ms.parse()?, ObserverZone::Named(zone.parse()?)),
                expected,
                "{zone} at {ms}"
            );
        }
        Ok(())
    }

    #[test]
    fn marker_precedes_the_input_once() {
        let input = json!({"messages":[{"id":"current","content":[{"providerOptions":{"scarlett":{"createdAt":1796127000000_i64}}}]}]});
        let mut history = vec![
            json!({"id":"previous","role":"assistant","createdAt":"2026-12-01T11:55:00Z","content":{"parts":[{"createdAt":1796126400000_i64}]}}),
        ];
        let first = prepare(&input, &mut history, "fallback");
        assert!(first.inserted);
        assert_eq!(first.boundary, Some(0));
        let signal = &history[1]["content"]["metadata"]["signal"];
        assert_eq!(signal["attributes"]["gapMs"], 600000);
        assert_eq!(signal["attributes"]["precedesMessageId"], "current");
        assert_eq!(
            history[1]["content"]["parts"][0]["createdAt"],
            1796126999999_i64
        );
        assert!(!prepare(&input, &mut history, "fallback").inserted);
        assert_eq!(history.len(), 2);
    }
}
