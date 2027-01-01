use super::types::*;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VisibleLink {
    pub source: String,
    pub target: String,
    pub kind: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkVisibility {
    pub edges: Vec<VisibleLink>,
    pub hidden: BTreeMap<String, LinkCount>,
    pub more: LinkCount,
}

pub const FOCUS_LINK_CAP: usize = 20;
pub const FOCUS_HISTORY_CAP: usize = 50;

pub fn visible_links(
    edges: &[KnowledgeGraphEdge],
    page_ids: &[String],
    selected: Option<&str>,
    all: bool,
) -> LinkVisibility {
    let known = page_ids
        .iter()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    let mut unique = BTreeMap::new();
    for edge in edges {
        if edge.source == edge.target
            || !known.contains(edge.source.as_str())
            || !known.contains(edge.target.as_str())
        {
            continue;
        }
        unique
            .entry((edge.kind.clone(), edge.source.clone(), edge.target.clone()))
            .or_insert_with(|| VisibleLink {
                source: edge.source.clone(),
                target: edge.target.clone(),
                kind: edge.kind.clone(),
            });
    }
    let unique = unique.into_values().collect::<Vec<_>>();
    let pairs = unique
        .iter()
        .map(|edge| ((edge.source.clone(), edge.target.clone()), edge))
        .collect::<BTreeMap<_, _>>();
    let mut shown = std::collections::BTreeSet::new();
    let mut more = LinkCount::default();
    if all {
        shown.extend(
            unique
                .iter()
                .map(|edge| (edge.kind.clone(), edge.source.clone(), edge.target.clone())),
        );
    } else if let Some(selected) = selected {
        let mut admitted = std::collections::BTreeSet::new();
        let mut over = std::collections::BTreeSet::new();
        let (mut incoming, mut outgoing) = (0, 0);
        for edge in &unique {
            let side = if edge.source == selected {
                &mut outgoing
            } else if edge.target == selected {
                &mut incoming
            } else {
                continue;
            };
            let pair = (edge.source.clone(), edge.target.clone());
            if !admitted.contains(&pair) && !over.contains(&pair) {
                if *side >= FOCUS_LINK_CAP {
                    over.insert(pair);
                    if edge.source == selected {
                        more.outgoing += 1;
                    } else {
                        more.incoming += 1;
                    }
                } else {
                    admitted.insert(pair.clone());
                    *side += 1;
                }
            }
            if admitted.contains(&pair) {
                shown.insert((edge.kind.clone(), edge.source.clone(), edge.target.clone()));
            }
        }
    }
    let drawn = unique
        .iter()
        .filter(|edge| {
            shown.contains(&(edge.kind.clone(), edge.source.clone(), edge.target.clone()))
        })
        .map(|edge| (edge.source.clone(), edge.target.clone()))
        .collect::<std::collections::BTreeSet<_>>();
    let mut hidden = BTreeMap::<String, LinkCount>::new();
    for ((source, target), _) in &pairs {
        if drawn.contains(&(source.clone(), target.clone())) {
            continue;
        }
        hidden.entry(source.clone()).or_default().outgoing += 1;
        hidden.entry(target.clone()).or_default().incoming += 1;
    }
    LinkVisibility {
        edges: unique
            .into_iter()
            .filter(|edge| {
                shown.contains(&(edge.kind.clone(), edge.source.clone(), edge.target.clone()))
            })
            .collect(),
        hidden,
        more,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineLink {
    pub item_id: String,
    pub incoming: bool,
    pub page_id: String,
    pub end_item_id: Option<String>,
    pub end_title: Option<String>,
    pub count: usize,
}

pub fn timeline_links(links: &KnowledgeItemLinks) -> (Vec<TimelineLink>, Vec<(String, bool)>) {
    let titles = links
        .end_items
        .iter()
        .map(|item| {
            (
                (item.page_id.clone(), item.item_id.clone()),
                item.title.clone(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut rows = Vec::new();
    let mut more = Vec::new();
    for item in &links.items {
        for (incoming, direction) in [(true, &item.incoming), (false, &item.outgoing)] {
            for edge in &direction.edges {
                let end = if incoming { &edge.from } else { &edge.to };
                let end_title = end
                    .item_id
                    .as_ref()
                    .and_then(|id| titles.get(&(end.page_id.clone(), id.clone())))
                    .cloned()
                    .flatten();
                rows.push(TimelineLink {
                    item_id: item.item_id.clone(),
                    incoming,
                    page_id: end.page_id.clone(),
                    end_item_id: end.item_id.clone(),
                    end_title,
                    count: edge.count,
                });
            }
            if direction.more {
                more.push((item.item_id.clone(), incoming));
            }
        }
    }
    (rows, more)
}

pub fn iso_from_local(value: &str) -> Option<String> {
    let (date, time) = value.split_once('T')?;
    let mut parts = date.split('-');
    let year = parts.next()?;
    let month = parts.next()?;
    let day = parts.next()?;
    if parts.next().is_some()
        || year.len() != 4
        || month.len() != 2
        || day.len() != 2
        || time.is_empty()
    {
        return None;
    }
    Some(format!("{value}:00Z"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(source: &str, target: &str, kind: &str) -> KnowledgeGraphEdge {
        KnowledgeGraphEdge {
            source: source.into(),
            target: target.into(),
            kind: kind.into(),
            count: None,
        }
    }

    #[test]
    fn focus_caps_distinct_pages_not_edge_kinds() {
        let edges = (0..21)
            .flat_map(|index| {
                let target = format!("p{index}");
                [
                    edge("selected", &target, "body"),
                    edge("selected", &target, "note"),
                ]
            })
            .collect::<Vec<_>>();
        let ids = std::iter::once("selected".to_owned())
            .chain((0..21).map(|index| format!("p{index}")))
            .collect::<Vec<_>>();
        let visible = visible_links(&edges, &ids, Some("selected"), false);
        assert_eq!(visible.edges.len(), 40);
        assert_eq!(visible.more.outgoing, 1);
        assert_eq!(visible.hidden["p20"].incoming, 1);
    }

    #[test]
    fn all_links_draw_only_between_known_pages() {
        let visible = visible_links(
            &[edge("a", "b", "body"), edge("b", "outside", "body")],
            &["a".into(), "b".into()],
            None,
            true,
        );
        assert_eq!(visible.edges.len(), 1);
        assert!(visible.hidden.is_empty());
    }

    #[test]
    fn timeline_rows_keep_direction_titles_and_lower_bounds() {
        let links = KnowledgeItemLinks {
            items: vec![KnowledgeItemLinkWindow {
                item_id: "i1".into(),
                outgoing: KnowledgeItemLinkDirection {
                    edges: vec![KnowledgeItemLink {
                        from: KnowledgeItemEndpoint {
                            page_id: "timeline".into(),
                            item_id: Some("i1".into()),
                        },
                        to: KnowledgeItemEndpoint {
                            page_id: "p2".into(),
                            item_id: Some("i2".into()),
                        },
                        count: 2,
                    }],
                    more: true,
                },
                ..Default::default()
            }],
            end_items: vec![KnowledgeEndItem {
                page_id: "p2".into(),
                item_id: "i2".into(),
                title: Some("Deploy".into()),
                item_type: None,
            }],
            ..Default::default()
        };
        let (rows, more) = timeline_links(&links);
        assert_eq!(rows[0].end_title.as_deref(), Some("Deploy"));
        assert!(!rows[0].incoming);
        assert_eq!(more, vec![("i1".into(), false)]);
    }

    #[test]
    fn local_datetime_becomes_utc_iso() {
        assert_eq!(
            iso_from_local("2027-01-01T12:30").as_deref(),
            Some("2027-01-01T12:30:00Z")
        );
        assert_eq!(iso_from_local("not-a-date"), None);
    }
}
