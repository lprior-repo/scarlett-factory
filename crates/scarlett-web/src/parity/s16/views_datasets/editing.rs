use super::*;

#[component]
pub fn CsvImport(
    project_id: String,
    dataset_id: String,
    mut table: Signal<Option<CsvTable>>,
    mut fields: Signal<Vec<CsvField>>,
    mut import: Signal<ImportState>,
    mut refresh: Signal<u64>,
) -> Element {
    let mut importing = use_signal(|| false);
    let parsed = table.read().clone();
    rsx! {
        section { class: "parity-panel", aria_labelledby: "csv-import-title",
            h2 { id: "csv-import-title", "Import CSV" }
            p { id: "csv-map-help", "Map each column using its keyboard-accessible select. Multiple Input or Ground Truth columns become objects keyed by column name." }
            label { r#for: "dataset-csv-file", "CSV file" }
            input { id: "dataset-csv-file", r#type: "file", accept: ".csv,text/csv", aria_describedby: "csv-map-help", onchange: move |event: FormEvent| async move {
                import.write().reset();
                let Some(file) = event.files().into_iter().next() else {
                    table.set(None);
                    import.write().error = Some("Choose a CSV file to import.".to_owned());
                    return;
                };
                if file.size() > super::super::csv::MAX_CSV_BYTES as u64 {
                    table.set(None);
                    import.write().error = Some(format!("CSV file must be at most {} bytes", super::super::csv::MAX_CSV_BYTES));
                    return;
                }
                match file.read_string().await {
                    Ok(text) => match parse_csv(&text) {
                        Ok(parsed) => { fields.set(initial_csv_fields(&parsed)); table.set(Some(parsed)); },
                        Err(message) => { table.set(None); import.write().error = Some(message); },
                    },
                    Err(message) => { table.set(None); import.write().error = Some(format!("Could not read the file: {message}")); },
                }
            } }
            if let Some(parsed) = parsed {
                div { class: "csv-column-mapping", role: "group", aria_label: "Map Columns",
                    for (index, header) in parsed.headers.iter().enumerate() {
                        div { key: "{index}",
                            label { r#for: "csv-map-{index}", "{header}" }
                            select { id: "csv-map-{index}", onchange: move |event| {
                                fields.write()[index] = CsvField::parse(&event.value());
                                import.write().error = None;
                            },
                                for field in [CsvField::Ignore, CsvField::Input, CsvField::GroundTruth, CsvField::Metadata] {
                                    option {
                                        key: "{field.value()}",
                                        value: field.value(),
                                        selected: fields.read().get(index).copied().unwrap_or(CsvField::Ignore) == field,
                                        "{field.label()}"
                                    }
                                }
                            }
                        }
                    }
                }
            p { role: "status", "Preview Data: {parsed.rows.len()} rows" }
            button { r#type: "button", disabled: importing() || import.read().uncertain || import.read().consumed(), onclick: {
                    let parsed = parsed.clone();
                    move |_| {
                        importing.set(true);
                        import.write().reset();
                        let items = csv_items(&parsed, &fields());
                        let project_id = project_id.clone();
                        let dataset_id = dataset_id.clone();
                        spawn(async move {
                            match items {
                                Err(message) => import.write().error = Some(message),
                                Ok(items) => {
                                    let total_rows = items.len();
                                    match import_items(&project_id, &dataset_id, &items).await {
                                        ImportProgress::Complete { confirmed_rows } => {
                                            import.write().confirmed(confirmed_rows);
                                            *refresh.write() += 1;
                                        },
                                        ImportProgress::Invalid { message } => import.write().error = Some(message),
                                        ImportProgress::Failed { chunk, confirmed_rows, message } => {
                                            import.write().unknown_outcome(&message, confirmed_rows, total_rows, chunk);
                                            *refresh.write() += 1;
                                        },
                                    }
                                },
                            }
                            importing.set(false);
                        });
                    }
                }, "Import {parsed.rows.len()} rows" }
            }
            if let Some(message) = import.read().error.clone() {
                div { role: "alert",
                    p { "{message}" }
                    button { r#type: "button", disabled: importing(), onclick: move |_| import.write().reset(), "Dismiss" }
                }
            }
            if let Some(message) = import.read().message.clone() { p { role: "status", "{message}" } }
        }
    }
}

pub fn dataset_edit(ctx: ScreenContext) -> Element {
    let dataset_id = ctx.dataset_id.clone().unwrap_or_default();
    let mut refresh = use_signal(|| 0_u64);
    let mut edits = use_signal(|| DatasetEdits::default());
    let mut initialized_for = use_signal(|| None::<String>);
    let mut scorers = use_resource({
        let project_id = ctx.project_id.clone();
        move || {
            let project_id = project_id.clone();
            async move { api::scorers(&project_id).await }
        }
    });
    let mut saving = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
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
            async move { api::get_dataset(&project_id, &id).await }
        }
    });
    if let Some(Ok(dataset)) = &*dataset.read() {
        if initialized_for() != Some(dataset.id.clone()) {
            edits.set(DatasetEdits::from_dataset(dataset));
            initialized_for.set(Some(dataset.id.clone()));
        }
    }
    let destination = href(
        &ctx,
        &format!("/datasets/{}", api_transport_encode(&dataset_id)),
    );
    let dataset_snapshot = dataset.read().clone();
    rsx! {
        main { class: "parity-page", "data-testid": "dataset-edit-page",
            h1 { "Edit dataset" }
            Link { to: destination.clone(), "Cancel" }
            match dataset_snapshot {
                Some(Ok(dataset)) => rsx! {
                    form { onsubmit: {
                        let dataset_id = dataset.id.clone();
                        let project_id = ctx.project_id.clone();
                        let dataset = dataset.clone();
                        move |event| {
                        event.prevent_default();
                        let body = edits.read().patch(&dataset);
                        let body = match body {
                            Ok(body) => body,
                            Err(message) => {
                                error.set(Some(message));
                                return;
                            }
                        };
                        if body.as_object().is_some_and(Map::is_empty) {
                            navigator.push(destination.clone());
                            return;
                        }
                        saving.set(true);
                        error.set(None);
                        let id = dataset_id.clone();
                        let navigator = navigator.clone();
                        let destination = destination.clone();
                        let project_id = project_id.clone();
                        spawn(async move {
                            match api::update_dataset(&project_id, &id, &body).await {
                                Ok(_) => { navigator.push(destination); }
                                Err(message) => { error.set(Some(format!("Failed to update dataset: {message}"))); }
                            }
                            saving.set(false);
                        });
                    } },
                        label { r#for: "edit-dataset-name", "Name" }
                        input {
                            id: "edit-dataset-name",
                            required: true,
                            placeholder: "Enter dataset name",
                            value: edits.read().name.clone(),
                            oninput: move |event| edits.write().name = event.value(),
                        }
                        label { r#for: "edit-dataset-description", "Description" }
                        textarea {
                            id: "edit-dataset-description",
                            placeholder: "Enter dataset description (optional)",
                            value: edits.read().description.clone(),
                            oninput: move |event| edits.write().description = event.value(),
                        }
                        SchemaEditor {
                            id: "edit-dataset-input-schema",
                            label: "Input schema",
                            value: edits.read().input_schema.clone(),
                            oninput: move |value| edits.write().input_schema = value,
                        }
                        SchemaEditor {
                            id: "edit-dataset-ground-truth-schema",
                            label: "Ground truth schema",
                            value: edits.read().ground_truth_schema.clone(),
                            oninput: move |value| edits.write().ground_truth_schema = value,
                        }
                        SchemaEditor {
                            id: "edit-dataset-request-context-schema",
                            label: "Request context schema",
                            value: edits.read().request_context_schema.clone(),
                            oninput: move |value| edits.write().request_context_schema = value,
                        }
                        fieldset {
                            legend { "Scorers" }
                            match &*scorers.read() {
                                Some(Ok(registry)) => rsx! {
                                    for (id, label) in scorer_options(registry) {
                                        label { r#for: "dataset-scorer-{id}",
                                            input {
                                                id: "dataset-scorer-{id}",
                                                r#type: "checkbox",
                                                checked: edits.read().scorer_ids.contains(&id),
                                                onchange: move |_| {
                                                    let mut edits = edits.write();
                                                    if edits.scorer_ids.contains(&id) {
                                                        edits.scorer_ids.retain(|candidate| candidate != &id);
                                                    } else {
                                                        edits.scorer_ids.push(id.clone());
                                                    }
                                                },
                                            }
                                            "{label}"
                                        }
                                    }
                                },
                                Some(Err(failure)) => rsx! {
                                    p { class: "parity-error", role: "alert", "Failed to load scorers: {failure}" }
                                    button { r#type: "button", onclick: move |_| scorers.restart(), "Retry scorers" }
                                },
                                None => rsx! { p { role: "status", "Loading scorers…" } },
                            }
                        }
                        button { r#type: "submit", disabled: saving(), "Save changes" }
                    }
                },
                    Some(Err(message)) => rsx! { ErrorView { error: message.clone(), title: "Failed to load dataset".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } } },
                None => rsx! { Loading { label: "Loading dataset".to_owned() } },
            }
            if let Some(message) = error() { p { role: "alert", "{message}" } }
        }
    }
}

#[component]
fn SchemaEditor(
    id: String,
    label: String,
    value: String,
    oninput: EventHandler<String>,
) -> Element {
    rsx! {
        label { r#for: "{id}", "{label} (JSON object; leave empty to clear)" }
        textarea {
            id: "{id}",
            value: "{value}",
            oninput: move |event| oninput.call(event.value()),
        }
    }
}
