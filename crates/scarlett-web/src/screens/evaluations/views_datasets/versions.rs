use super::*;

fn selected_item_version(history: &[DatasetItem], selected: Option<i64>) -> Option<&DatasetItem> {
    match selected {
        Some(version) => history.iter().find(|item| item.dataset_version == version),
        None => history.iter().max_by_key(|item| item.dataset_version),
    }
}

pub fn item_versions(ctx: ScreenContext) -> Element {
    let dataset_id = ctx.dataset_id.clone().unwrap_or_default();
    let item_id = ctx.item_id.clone().unwrap_or_default();
    let selected = positive(ctx.first("version"));
    let compare = positive(ctx.first("compare"));
    let diff = ctx.first("view") == Some("diff");
    let mut refresh = use_signal(|| 0_u64);
    let navigator = use_navigator();
    let dataset = dataset_id.clone();
    let item = item_id.clone();
    let project_id = ctx.project_id.clone();
    let history = use_resource({
        let dataset = dataset.clone();
        let item = item.clone();
        let project_id = project_id.clone();
        move || {
            let _ = refresh();
            let dataset = dataset.clone();
            let item = item.clone();
            let project_id = project_id.clone();
            async move { api::item_history(&project_id, &dataset, &item).await }
        }
    });
    let left = history
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(|history| selected_item_version(history, selected))
        .cloned();
    let left_number = left.as_ref().map(|item| item.dataset_version);
    let right_dataset = dataset_id.clone();
    let right_item = item_id.clone();
    let right_project_id = ctx.project_id.clone();
    let right = use_resource({
        let right_dataset = right_dataset.clone();
        let right_item = right_item.clone();
        let right_project_id = right_project_id.clone();
        move || {
            let _ = refresh();
            let compare = compare;
            let right_dataset = right_dataset.clone();
            let right_item = right_item.clone();
            let right_project_id = right_project_id.clone();
            async move {
                match compare {
                    Some(version) => {
                        api::item_version(&right_project_id, &right_dataset, &right_item, version)
                            .await
                            .map(Some)
                    }
                    None => Ok(None),
                }
            }
        }
    });
    let path = context_path(
        &ctx,
        &format!(
            "/datasets/{}/items/{}/versions",
            api_transport_encode(&dataset_id),
            api_transport_encode(&item_id)
        ),
    );
    let update_ctx = ctx.clone();
    let update_path = path.clone();
    let history_snapshot = history.read().clone();
    let right_snapshot = right.read().clone();
    rsx! {
        main { class: "screen-page", "data-testid": "item-versions-page",
            h1 { "Item Version History" }
            Link { to: href(&ctx, &format!("/datasets/{}", api_transport_encode(&dataset_id))), "Back to dataset" }
            match &history_snapshot {
                Some(Ok(history)) => rsx! {
                    div { class: "version-pickers",
                        label { r#for: "item-version", "Version" }
                        select { id: "item-version", aria_label: "Version", value: left_number.map(|value| value.to_string()).unwrap_or_default(), onchange: {
                            let update_path = update_path.clone();
                            let update_ctx = update_ctx.clone();
                            let navigator = navigator.clone();
                            move |event| {
                            let value = event.value();
                            navigator.push(with_query(&update_path, &update_ctx, &[("version", Some(&value))]));
                        } },
                            option { value: "", selected: left_number.is_none(), "Select version" }
                            for version in history {
                                option {
                                    key: "{version.dataset_version}",
                                    value: "{version.dataset_version}",
                                    selected: left_number == Some(version.dataset_version),
                                    "v. {version.dataset_version}"
                                }
                            }
                        }
                        label { r#for: "item-compare", "Compare version" }
                        select { id: "item-compare", aria_label: "Compare version", value: compare.map(|value| value.to_string()).unwrap_or_default(), onchange: {
                            let update_path = update_path.clone();
                            let update_ctx = update_ctx.clone();
                            let navigator = navigator.clone();
                            move |event| {
                            let value = event.value();
                            navigator.push(with_query(&update_path, &update_ctx, &[("compare", Some(&value))]));
                        } },
                            option { value: "", selected: compare.is_none(), "Select a version to compare" }
                            for version in history.iter() {
                                option {
                                    key: "{version.dataset_version}",
                                    value: "{version.dataset_version}",
                                    selected: compare == Some(version.dataset_version),
                                    disabled: Some(version.dataset_version) == left_number,
                                    "v. {version.dataset_version}"
                                }
                            }
                        }
                    }
                    if compare.is_some() {
                        button { r#type: "button", aria_pressed: diff.to_string(), onclick: {
                            let update_path = update_path.clone();
                            let update_ctx = update_ctx.clone();
                            let navigator = navigator.clone();
                            move |_| {
                            navigator.push(with_query(&update_path, &update_ctx, &[("view", if diff { None } else { Some("diff") })]));
                        } }, if diff { "Default view" } else { "Diff view" } }
                    }
                    div { class: "version-columns",
                        if let Some(version) = selected.filter(|_| left.is_none()) {
                            p { role: "alert", "Version {version} not found" }
                        } else {
                            VersionDetails { title: "Version", item: left.clone(), other: right_snapshot.as_ref().and_then(|result| result.as_ref().ok()).cloned().flatten(), diff }
                        }
                        match (compare, &right_snapshot) {
                            (None, _) => rsx! { section { h2 { "No version selected" }, p { "Pick a version above to compare it with the one on the left." } } },
                            (Some(version), Some(Ok(None))) => rsx! { EmptyState { message: format!("Version {version} not found") } },
                            (Some(version), Some(Ok(Some(item)))) => rsx! { VersionDetails { title: format!("Version {version}"), item: Some(item.clone()), other: left.clone(), diff } },
                            (Some(_), Some(Err(message))) => rsx! { ErrorView { error: message.clone(), title: "Failed to load item version".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } } },
                            (Some(_), None) => rsx! { Loading { label: "Loading version".to_owned() } },
                        }
                    }
                },
                Some(Err(message)) => rsx! { ErrorView { error: message.clone(), title: "Failed to load item versions".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } } },
                None => rsx! { Loading { label: "Loading versions...".to_owned() } },
            }
        }
    }
}

#[test]
fn missing_item_version_never_substitutes_latest() {
    let history = [3, 1].map(|dataset_version| DatasetItem {
        dataset_version,
        ..DatasetItem::default()
    });
    assert_eq!(selected_item_version(&history, Some(2)), None);
    assert_eq!(selected_item_version(&history, Some(1)), Some(&history[1]));
    assert_eq!(selected_item_version(&history, None), Some(&history[0]));
}

#[component]
fn VersionDetails(
    title: String,
    item: Option<DatasetItem>,
    other: Option<DatasetItem>,
    diff: bool,
) -> Element {
    let Some(item) = item else {
        return rsx! { section { h2 { "{title}" }, EmptyState { message: "Item data not available".to_owned() } } };
    };
    rsx! {
        section { class: "screen-panel",
            h2 { "{title}" }
            p { "v. {item.dataset_version}" }
            JsonValue { label: "Input", value: item.input.clone() }
            JsonValue { label: "Ground Truth", value: item.ground_truth.clone().unwrap_or(Value::Null) }
            JsonValue { label: "Metadata", value: item.metadata.clone().map(|value| json!(value)).unwrap_or(Value::Null) }
            if diff {
                if let Some(other) = other {
                    if item.input != other.input { p { class: "diff-changed", "Input changed" } }
                    if item.ground_truth != other.ground_truth { p { class: "diff-changed", "Ground Truth changed" } }
                    if item.metadata != other.metadata { p { class: "diff-changed", "Metadata changed" } }
                }
            }
        }
    }
}

pub fn dataset_versions(ctx: ScreenContext) -> Element {
    let dataset_id = ctx.dataset_id.clone().unwrap_or_default();
    let ids = ctx
        .first("ids")
        .unwrap_or_default()
        .split(',')
        .filter_map(|value| value.parse::<i64>().ok())
        .filter(|value| *value > 0)
        .take(2)
        .collect::<Vec<_>>();
    let mut refresh = use_signal(|| 0_u64);
    let navigator = use_navigator();
    let id = dataset_id.clone();
    let project_id = ctx.project_id.clone();
    let dataset = use_resource({
        let id = id.clone();
        let project_id = project_id.clone();
        move || {
            let _ = refresh();
            let id = id.clone();
            let project_id = project_id.clone();
            async move {
                let dataset = api::get_dataset(&project_id, &id).await?;
                let versions = api::all_dataset_versions(&project_id, &id).await?;
                Ok::<_, LoadError>((dataset, versions))
            }
        }
    });
    let left_id = dataset_id.clone();
    let right_id = dataset_id.clone();
    let left_project_id = ctx.project_id.clone();
    let right_project_id = ctx.project_id.clone();
    let left_version = ids.first().copied();
    let right_version = ids.get(1).copied();
    let left = use_resource({
        let left_id = left_id.clone();
        let left_project_id = left_project_id.clone();
        move || {
            let _ = refresh();
            let version = left_version;
            let left_id = left_id.clone();
            let left_project_id = left_project_id.clone();
            async move {
                match version {
                    Some(version) => load_version_items(&left_project_id, &left_id, version)
                        .await
                        .map(Some),
                    None => Ok(None),
                }
            }
        }
    });
    let right = use_resource({
        let right_id = right_id.clone();
        let right_project_id = right_project_id.clone();
        move || {
            let _ = refresh();
            let version = right_version;
            let right_id = right_id.clone();
            let right_project_id = right_project_id.clone();
            async move {
                match version {
                    Some(version) => load_version_items(&right_project_id, &right_id, version)
                        .await
                        .map(Some),
                    None => Ok(None),
                }
            }
        }
    });
    let path = context_path(
        &ctx,
        &format!("/datasets/{}/versions", api_transport_encode(&dataset_id)),
    );
    let update_ctx = ctx.clone();
    rsx! {
        main { class: "screen-page", "data-testid": "dataset-versions-page",
            h1 { "Versions" }
            Link { to: href(&ctx, &format!("/datasets/{}", api_transport_encode(&dataset_id))), "Back to dataset" }
            match &*dataset.read() {
                Some(Ok((dataset, versions))) => rsx! {
                    h2 { "Comparing {ids.len()} versions of {dataset.name}" }
                    div { class: "version-pickers",
                        VersionSelect { id: "dataset-version-a", label: "Version A", versions: versions.clone(), selected: left_version, other: right_version, slot: 0, path: path.clone(), ctx: update_ctx.clone() }
                        VersionSelect { id: "dataset-version-b", label: "Version B", versions: versions.clone(), selected: right_version, other: left_version, slot: 1, path: path.clone(), ctx: update_ctx.clone() }
                    }
                    if ids.len() < 2 {
                        EmptyState { message: "Select at least two versions to compare.".to_owned() }
                    } else if let (Some(left_version), Some(right_version)) = (left_version, right_version) {
                        VersionComparison { ctx: ctx.clone(), left: left_version, right: right_version, left_items: left.read().clone(), right_items: right.read().clone(), retry: move |_| refresh += 1 }
                    }
                },
                Some(Err(message)) => rsx! { ErrorView { error: message.clone(), title: "Could not load the versions.".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } } },
                None => rsx! { Loading { label: "Loading versions...".to_owned() } },
            }
        }
    }
}

async fn load_version_items(
    project_id: &str,
    dataset: &str,
    version: i64,
) -> Result<Vec<DatasetItem>, LoadError> {
    api::all_items(project_id, dataset, Some(version)).await
}

fn comparison_selection(other: Option<i64>, slot: usize, value: &str) -> String {
    let next = positive(Some(value));
    let ids = if slot == 0 { [next, other] } else { [other, next] };
    ids.iter().flatten().map(i64::to_string).collect::<Vec<_>>().join(",")
}

#[test]
fn selecting_second_version_preserves_first_version() {
    assert_eq!(comparison_selection(Some(3), 1, "2"), "3,2");
    assert_eq!(comparison_selection(Some(2), 0, "4"), "4,2");
}

#[component]
fn VersionSelect(
    id: String,
    label: String,
    versions: Vec<DatasetVersion>,
    selected: Option<i64>,
    other: Option<i64>,
    slot: usize,
    path: String,
    ctx: ScreenContext,
) -> Element {
    let navigator = use_navigator();
    rsx! {
        label { r#for: "{id}", "{label}" }
        select { id: "{id}", aria_label: "{label}", onchange: move |event| {
            let value = comparison_selection(other, slot, &event.value());
            let path = path.clone();
            let ctx = ctx.clone();
            navigator.replace(with_query(&path, &ctx, &[("ids", Some(&value))]));
        },
            option { value: "", selected: selected.is_none(), "Select version" }
            for version in versions {
                option {
                    key: "{version.version}",
                    value: "{version.version}",
                    selected: selected == Some(version.version),
                    "v{version.version}"
                }
            }
        }
    }
}

#[component]
fn VersionComparison(
    ctx: ScreenContext,
    left: i64,
    right: i64,
    left_items: Option<Result<Option<Vec<DatasetItem>>, LoadError>>,
    right_items: Option<Result<Option<Vec<DatasetItem>>, LoadError>>,
    retry: EventHandler<()>,
) -> Element {
    if let Some(Err(error)) = left_items.as_ref() {
        return rsx! { ErrorView { error: error.clone(), title: "Failed to load items".to_owned(), retry } };
    }
    if let Some(Err(error)) = right_items.as_ref() {
        return rsx! { ErrorView { error: error.clone(), title: "Failed to load items".to_owned(), retry } };
    }
    let (Some(Ok(Some(left_items))), Some(Ok(Some(right_items)))) = (left_items, right_items)
    else {
        return rsx! { Loading { label: "Loading items".to_owned() } };
    };
    let mut ids = left_items
        .iter()
        .chain(right_items.iter())
        .map(|item| item.id.clone())
        .collect::<Vec<_>>();
    ids.sort();
    ids.dedup();
    rsx! {
        table { class: "screen-table",
            thead { tr { th { "ID" }, th { "Version A" }, th { "Version B" }, th { "Status" } } }
            tbody { for id in ids {
                {
                    let a = left_items.iter().find(|item| item.id == id);
                    let b = right_items.iter().find(|item| item.id == id);
                    let status = match (a, b) {
                        (Some(a), Some(b)) if a.dataset_version == b.dataset_version => "Same in both versions",
                        (Some(_), Some(_)) => "Changed in this version",
                        (Some(_), None) if left > right => "Added in this version",
                        (Some(_), None) => "Not present in this version",
                        (None, Some(_)) if right > left => "Added in this version",
                        (None, Some(_)) => "Deleted in this version",
                        (None, None) => "",
                    };
                    rsx! { tr { key: "{id}",
                        td { "{id}" }
                        td { "{a.map(|item| item.dataset_version.to_string()).unwrap_or_default()}" }
                        td { "{b.map(|item| item.dataset_version.to_string()).unwrap_or_default()}" }
                        td { "{status}" }
                    } }
                }
            } }
        }
    }
}
