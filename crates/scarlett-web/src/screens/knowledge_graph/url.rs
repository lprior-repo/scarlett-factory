use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExplorerView {
    #[default]
    Tree,
    Graph,
    Page,
}

impl ExplorerView {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tree => "tree",
            Self::Graph => "graph",
            Self::Page => "page",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Tree => Self::Graph,
            Self::Graph => Self::Page,
            Self::Page => Self::Tree,
        }
    }

    pub fn previous(self) -> Self {
        match self {
            Self::Tree => Self::Page,
            Self::Graph => Self::Tree,
            Self::Page => Self::Graph,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tree => "Tree",
            Self::Graph => "Graph",
            Self::Page => "Page",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExplorerUrl {
    pub instance: Option<String>,
    pub page: Option<String>,
    pub item: Option<String>,
    pub view: Option<ExplorerView>,
}

impl ExplorerUrl {
    pub fn parse(query: &str) -> Self {
        let params = parse_query(query);
        let page = parameter(&params, "page").filter(|value| !value.is_empty());
        let view = match parameter(&params, "view").as_deref() {
            Some("graph") => Some(ExplorerView::Graph),
            Some("page") => Some(ExplorerView::Page),
            Some("tree") => Some(ExplorerView::Tree),
            _ if page.is_some() => Some(ExplorerView::Page),
            _ => None,
        };
        Self {
            instance: parameter(&params, "instance").filter(|value| !value.is_empty()),
            page,
            item: parameter(&params, "item").filter(|value| !value.is_empty()),
            view,
        }
    }

    pub fn effective_view(&self) -> ExplorerView {
        self.view.unwrap_or_default()
    }

    pub fn query(&self) -> String {
        let mut params = Vec::new();
        if let Some(instance) = &self.instance {
            params.push(("instance", instance.clone()));
        }
        if let Some(page) = &self.page {
            params.push(("page", page.clone()));
        }
        if let Some(item) = &self.item {
            params.push(("item", item.clone()));
        }
        if let Some(view) = self.view {
            params.push(("view", view.as_str().to_owned()));
        }
        encode_query(&params)
    }

    pub fn select_instance(&self, instance: &str) -> Self {
        Self {
            instance: Some(instance.to_owned()),
            ..Self::default()
        }
    }

    pub fn select_page(&self, page: &str, item: Option<&str>) -> Self {
        Self {
            page: Some(page.to_owned()),
            item: item.map(str::to_owned),
            view: Some(ExplorerView::Page),
            ..self.clone()
        }
    }

    pub fn select_view(&self, view: ExplorerView) -> Self {
        Self {
            view: Some(view),
            ..self.clone()
        }
    }

    pub fn clear_page(&self) -> Self {
        Self {
            page: None,
            item: None,
            ..self.clone()
        }
    }

    pub fn canonical_page(&self, id: &str) -> Self {
        Self {
            page: Some(id.to_owned()),
            ..self.clone()
        }
    }
}

fn parse_query(query: &str) -> BTreeMap<String, Vec<String>> {
    let mut params: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pair in query.trim_start_matches('?').split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        params.entry(decode(key)).or_default().push(decode(value));
    }
    params
}

fn parameter(params: &BTreeMap<String, Vec<String>>, key: &str) -> Option<String> {
    params.get(key)?.first().cloned()
}

fn encode_query(params: &[(&str, String)]) -> String {
    params
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

pub fn encode(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                output.push(char::from(byte));
            }
            b' ' => output.push_str("%20"),
            _ => output.push_str(&format!("%{byte:02X}")),
        }
    }
    output
}

fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                output.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        output.push(if bytes[index] == b'+' {
            b' '
        } else {
            bytes[index]
        });
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_without_view_opens_page_detail() {
        assert_eq!(
            ExplorerUrl::parse("page=p1").effective_view(),
            ExplorerView::Page
        );
        assert_eq!(
            ExplorerUrl::parse("page=p1&view=tree").effective_view(),
            ExplorerView::Tree
        );
        assert_eq!(ExplorerUrl::parse("").effective_view(), ExplorerView::Tree);
    }

    #[test]
    fn instance_selection_resets_page_item_and_view() {
        let url = ExplorerUrl::parse("instance=main&page=p1&item=i1&view=graph");
        assert_eq!(url.select_instance("docs").query(), "instance=docs");
    }

    #[test]
    fn page_selection_replaces_item_and_empty_canvas_drops_both() {
        let url = ExplorerUrl::parse("instance=main&page=p1&item=i1&view=graph");
        assert_eq!(
            url.select_page("p2", None).query(),
            "instance=main&page=p2&view=page"
        );
        assert_eq!(url.clear_page().query(), "instance=main&view=graph");
    }

    #[test]
    fn query_round_trip_preserves_reference_characters() {
        let url = ExplorerUrl::parse("instance=main&page=site%3Aagent_api%23pricing&view=page");
        assert_eq!(url.page.as_deref(), Some("site:agent_api#pricing"));
        assert_eq!(ExplorerUrl::parse(&url.query()), url);
    }

    #[test]
    fn tab_order_wraps_in_both_directions() {
        assert_eq!(ExplorerView::Tree.next(), ExplorerView::Graph);
        assert_eq!(ExplorerView::Page.next(), ExplorerView::Tree);
        assert_eq!(ExplorerView::Tree.previous(), ExplorerView::Page);
    }
}
