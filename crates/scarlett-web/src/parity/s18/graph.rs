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
    // Keep first-seen order: the focus cap is applied to the edges in the
    // order supplied by the graph, not to lexicographically sorted page IDs.
    let mut seen = std::collections::BTreeSet::new();
    let mut unique = Vec::new();
    for edge in edges {
        if edge.source == edge.target
            || !known.contains(edge.source.as_str())
            || !known.contains(edge.target.as_str())
        {
            continue;
        }
        let key = (edge.kind.clone(), edge.source.clone(), edge.target.clone());
        if seen.insert(key) {
            unique.push(VisibleLink {
                source: edge.source.clone(),
                target: edge.target.clone(),
                kind: edge.kind.clone(),
            });
        }
    }
    let edge_key = |edge: &VisibleLink| {
        (
            edge.kind.clone(),
            edge.source.clone(),
            edge.target.clone(),
        )
    };
    let mut shown = std::collections::BTreeSet::new();
    let mut more = LinkCount::default();
    if all {
        shown.extend(unique.iter().map(edge_key));
    } else if let Some(selected) = selected {
        // Cap distinct neighbouring pages, not individual edge kinds. Once a
        // page is admitted or over the cap, all of its edge kinds share that
        // decision; otherwise one page could consume the cap twice and be
        // reported as both visible and hidden.
        let mut admitted = std::collections::BTreeSet::new();
        let mut over = std::collections::BTreeSet::new();
        let (mut incoming, mut outgoing) = (0, 0);
        for edge in &unique {
            let (side, neighbour, is_outgoing) = if edge.source == selected {
                (&mut outgoing, &edge.target, true)
            } else if edge.target == selected {
                (&mut incoming, &edge.source, false)
            } else {
                continue;
            };
            if !admitted.contains(neighbour) && !over.contains(neighbour) {
                if *side >= FOCUS_LINK_CAP {
                    over.insert(neighbour.clone());
                    if is_outgoing {
                        more.outgoing += 1;
                    } else {
                        more.incoming += 1;
                    }
                } else {
                    admitted.insert(neighbour.clone());
                    *side += 1;
                }
            }
            if admitted.contains(neighbour) {
                shown.insert(edge_key(edge));
            }
        }
    }
    let drawn = unique
        .iter()
        .filter(|edge| shown.contains(&edge_key(edge)))
        .map(|edge| (edge.source.clone(), edge.target.clone()))
        .collect::<std::collections::BTreeSet<_>>();
    let mut hidden = BTreeMap::<String, LinkCount>::new();
    let mut hidden_pairs = std::collections::BTreeSet::new();
    for edge in &unique {
        let key = (edge.source.clone(), edge.target.clone());
        if drawn.contains(&key) || !hidden_pairs.insert(key) {
            continue;
        }
        hidden.entry(edge.source.clone()).or_default().outgoing += 1;
        hidden.entry(edge.target.clone()).or_default().incoming += 1;
    }
    LinkVisibility {
        edges: unique
            .into_iter()
            .filter(|edge| shown.contains(&edge_key(edge)))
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

pub fn link_counts_hidden_text(links: LinkCount) -> String {
    super::client::link_counts_text(links, 0)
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
    fn hidden_link_counts_have_accessible_text() {
        assert_eq!(
            link_counts_hidden_text(LinkCount {
                incoming: 2,
                outgoing: 3
            }),
            "2 links in, 3 links out"
        );
    }
}
