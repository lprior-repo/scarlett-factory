use super::*;

pub(super) fn review_resource_key(context: &ScreenContext) -> String {
    context.project_id.clone()
}

pub fn review_queue(context: ScreenContext) -> Element {
    let key = review_resource_key(&context);
    rsx! { ReviewQueue { key: "{key}", context } }
}

#[component]
fn ReviewQueue(context: ScreenContext) -> Element {
    let navigator = use_navigator();
    let mut refresh = use_signal(|| 0_u64);
    let mut selected = use_signal(BTreeSet::<String>::new);
    let mut mutation_error = use_signal(|| None::<MutationFailure>);
    let mut mutation_pending = use_signal(BTreeSet::<String>::new);
    let mut show_analyze = use_signal(|| false);
    let mut analyze_model = use_signal(String::new);
    let mut analyze_prompt = use_signal(String::new);
    let mut analyze_error = use_signal(|| None::<AnalyzeFailure>);
    let mut analyze_pending = use_signal(|| false);
    let mut proposals = use_signal(Vec::<Proposal>::new);
    let mut show_proposals = use_signal(|| false);
    let mut proposal_error = use_signal(|| None::<ProposalFailure>);
    let mut proposal_pending = use_signal(|| false);
    let mut new_tag = use_signal(String::new);
    let mut detail_tag = use_signal(String::new);
    let mut close_detail = use_signal(|| false);
    let mut confirm_remove = use_signal(|| false);
    let mut open_trace = use_signal(|| None::<String>);
    let effect_context = context.clone();
    let effect_navigator = navigator.clone();
    use_effect(move || {
        if close_detail() {
            close_detail.set(false);
            let query = changed_query(&effect_context, &[("review", None)]);
            effect_navigator.replace(review_path(&effect_context, query));
        }
    });

    let status = review_status(&context);
    let tag = context.first("tag").unwrap_or_default().to_owned();
    let target_type = context.first("targetType").unwrap_or_default().to_owned();
    let target_id = context.first("targetId").unwrap_or_default().to_owned();
    let experiment_id = context.first("experiment").unwrap_or_default().to_owned();
    let featured = context.first("review").unwrap_or_default().to_owned();

    let resource_context = context.clone();
    let queue = use_resource(use_reactive!(|resource_context| {
        let _ = refresh();
        async move { load_queue(&resource_context.project_id, &resource_context).await }
    }));

    let snapshot = if queue.state()() == UseResourceState::Pending {
        None
    } else {
        queue.read().clone()
    };
    let data = snapshot
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .cloned();
    let items = data
        .as_ref()
        .map(|data| visible_items(data, &tag))
        .unwrap_or_default();
    let options = data
        .as_ref()
        .map(|data| tag_options(&data.items))
        .unwrap_or_default();
    let untagged_count = data
        .as_ref()
        .map(|data| {
            data.items
                .iter()
                .filter(|item| result_tags(&item.result).is_empty())
                .count()
        })
        .unwrap_or(0);
    let selected_items = items
        .iter()
        .filter(|item| selected().contains(&item.result.id))
        .cloned()
        .collect::<Vec<_>>();
    let all_selected = !items.is_empty()
        && items
            .iter()
            .all(|item| selected().contains(&item.result.id));
    let featured_item = items
        .iter()
        .find(|item| item.result.id == featured)
        .cloned();
    let featured_index = items.iter().position(|item| item.result.id == featured);
    let key_context = context.clone();
    let key_featured = featured.clone();
    let key_navigator = navigator.clone();
    let accepted_count = proposals
        .read()
        .iter()
        .filter(|proposal| proposal.accepted)
        .count();
    let proposal_count = proposals.read().len();
    let proposal_selection_label =
        format!("{accepted_count} of {proposal_count} proposals selected");
    let accept_proposals_label = format!("Accept {accepted_count} proposals");

    rsx! {
        main {
            class: "review-queue-page",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    if open_trace().is_some() {
                        open_trace.set(None);
                    } else if show_proposals() {
                        if !proposal_pending() {
                            show_proposals.set(false);
                        }
                    } else if show_analyze() {
                        if !analyze_pending() {
                            show_analyze.set(false);
                        }
                    } else if !key_featured.is_empty() {
                        let query = changed_query(&key_context, &[("review", None)]);
                        key_navigator.replace(review_path(&key_context, query));
                    }
                }
            },
            nav { class: "parity-breadcrumbs", aria_label: "Breadcrumb",
                Link { to: format!("/factories/{}/experiments", encode(&context.project_id)), "Experiments" }
                span { " / " }
                span { "Review queue" }
            }
            h1 { class: "sr-only", "Review Queue" }
            section { class: "review-filters", aria_label: "Review queue filters",
                label { r#for: "review-experiment", "Experiment" }
                select {
                    id: "review-experiment",
                    aria_label: "Experiment",
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                            let value = event.value();
                            let query = scope_query(&context, &[("experiment", Some(value))]);
                            navigator.push(review_path(&context, query));
                        }
                    },
                    option { value: "", selected: experiment_id.is_empty(), "All experiments" }
                    for experiment in data.as_ref().map(|data| data.experiments.as_slice()).unwrap_or(&[]) {
                        option {
                            key: "{experiment.id}",
                            value: "{experiment.id}",
                            selected: experiment.id == experiment_id,
                            "{experiment.display_name()}"
                        }
                    }
                }
                label { r#for: "review-status", "Status" }
                select {
                    id: "review-status",
                    aria_label: "Status",
                    value: "{status_label(status)}",
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                            let value = if event.value() == "Completed" { "complete" } else { "needs-review" };
                            let query = scope_query(&context, &[("status", Some(value.to_owned()))]);
                            selected.set(BTreeSet::new());
                            navigator.push(review_path(&context, query));
                        }
                    },
                    option { value: "Review queue", "Review queue" }
                    option { value: "Completed", "Completed" }
                }
                label { r#for: "review-tag", "Tag" }
                select {
                    id: "review-tag",
                    aria_label: "Tag",
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                            let value = event.value();
                            let query = changed_query(&context, &[("tag", Some(value)), ("review", None)]);
                            navigator.push(review_path(&context, query));
                        }
                    },
                    option { value: "", selected: tag.is_empty(), "All tags" }
                    if untagged_count > 0 {
                        option { value: UNTAGGED, selected: tag == UNTAGGED, "Untagged" }
                    }
                    for option in &options {
                        option {
                            key: "{option}",
                            value: "{option}",
                            selected: option == &tag,
                            "{option}"
                        }
                    }
                }
                label { r#for: "review-target-type", "Target type" }
                select {
                    id: "review-target-type",
                    value: "{target_type}",
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                            let value = event.value();
                            let query = scope_query(&context, &[("targetType", Some(value))]);
                            navigator.push(review_path(&context, query));
                        }
                    },
                    option { value: "", "All target types" }
                    option { value: "agent", "Agent" }
                    option { value: "agent-controller", "Agent controller" }
                    option { value: "workflow", "Workflow" }
                    option { value: "scorer", "Scorer" }
                }
                if !target_type.is_empty() {
                    label { r#for: "review-target-id", "Target" }
                    input {
                        id: "review-target-id",
                        value: "{target_id}",
                        onchange: {
                            let context = context.clone();
                            let navigator = navigator.clone();
                            move |event| {
                                let value = event.value();
                                let query = scope_query(&context, &[("targetId", Some(value))]);
                                navigator.push(review_path(&context, query));
                            }
                        }
                    }
                }
                if !experiment_id.is_empty() {
                    Link {
                        class: "review-see-experiment",
                        to: experiment_path(&context.project_id, &experiment_id, None),
                        "See experiment"
                    }
                }
            }
            match &snapshot {
                None => rsx! { p { class: "parity-loading", role: "status", "Loading review queue…" } },
                Some(Err(LoadError::Unauthorized)) => rsx! {
                    section { class: "parity-error", role: "alert",
                        h2 { "Session expired" }
                        p { "Your session has expired. Sign in again." }
                        button { r#type: "button", onclick: { let mut refresh = refresh; move |_| refresh += 1 }, "Retry" }
                    }
                },
                Some(Err(LoadError::Forbidden)) => rsx! {
                    section { class: "parity-error", role: "alert",
                        h2 { "Permission denied" }
                        p { "You do not have permission to access experiments." }
                        button { r#type: "button", onclick: { let mut refresh = refresh; move |_| refresh += 1 }, "Retry" }
                    }
                },
                Some(Err(error)) => rsx! {
                    section { class: "parity-error", role: "alert",
                        h2 { "Failed to load experiments" }
                        p { "{error}" }
                        button { r#type: "button", onclick: { let mut refresh = refresh; move |_| refresh += 1 }, "Retry" }
                    }
                },
                Some(Ok(data)) => rsx! {
                    if let Some(failure) = mutation_error.read().as_ref() {
                        div { class: "parity-error", role: "alert",
                            p { "{failure.message}" }
                            button { r#type: "button", onclick: move |_| mutation_error.set(None), "Dismiss" }
                            button {
                                r#type: "button",
                                onclick: {
                                    let project_id = context.project_id.clone();
                                    let requests = failure.requests.clone();
                                    move |_| run_mutations(project_id.clone(), requests.clone(), mutation_pending, mutation_error, refresh, selected, close_detail)
                                },
                                "Retry"
                            }
                        }
                    }
                    if status == REVIEW_STATUS && !selected_items.is_empty() {
                        section { class: "review-selection", aria_label: "Selected items",
                            span { "{selected_items.len()} selected" }
                            label { r#for: "review-bulk-tag", "Tag" }
                            input {
                                id: "review-bulk-tag",
                                placeholder: "Add tag",
                                value: "{new_tag}",
                                oninput: move |event| new_tag.set(event.value())
                            }
                            button {
                                r#type: "button",
                                disabled: new_tag.read().trim().is_empty() || !mutation_pending.read().is_empty(),
                                onclick: {
                                    let project_id = context.project_id.clone();
                                    let items = selected_items.clone();
                                    move |_| {
                                        let tag = new_tag.read().trim().to_owned();
                                        if tag.is_empty() {
                                            return;
                                        }
                                        let requests = items.iter().filter_map(|item| {
                                            let tags = merge_tags(&result_tags(&item.result), std::slice::from_ref(&tag));
                                            tag_request(item, tags, "update tags")
                                        }).collect::<Vec<_>>();
                                        if !requests.is_empty() {
                                            new_tag.set(String::new());
                                        }
                                        run_mutations(project_id.clone(), requests, mutation_pending, mutation_error, refresh, selected, close_detail);
                                    }
                                },
                                "Apply tag"
                            }
                            button {
                                r#type: "button",
                                disabled: !mutation_pending.read().is_empty(),
                                onclick: {
                                    let project_id = context.project_id.clone();
                                    let items = selected_items.clone();
                                    move |_| {
                                        let requests = items.iter().map(|item| MutationRequest {
                                            item: item.clone(),
                                            patch: ResultPatch::status(COMPLETE_STATUS),
                                            operation: "mark as reviewed",
                                            close_detail: false,
                                        }).collect::<Vec<_>>();
                                        run_mutations(project_id.clone(), requests, mutation_pending, mutation_error, refresh, selected, close_detail);
                                    }
                                },
                                "Mark as reviewed"
                            }
                            details { class: "review-more-actions",
                                summary { aria_label: "More actions", "More actions" }
                                button {
                                    r#type: "button",
                                    onclick: move |_| {
                                        analyze_error.set(None);
                                        show_analyze.set(true);
                                    },
                                    "Analyze"
                                }
                                button {
                                    r#type: "button",
                                    disabled: !mutation_pending.read().is_empty(),
                                    onclick: move |_| confirm_remove.set(true),
                                    "Remove from queue"
                                }
                            }
                        }
                    }
                    if *confirm_remove.read() {
                        div { class: "parity-dialog", role: "alertdialog", aria_modal: "true", aria_labelledby: "remove-queue-title",
                            h2 { id: "remove-queue-title", "Remove {selected_items.len()} items from queue" }
                            p { "This clears the review status for every selected result. This cannot be undone." }
                            if let Some(failure) = mutation_error.read().as_ref() {
                                p { class: "parity-error", role: "alert", "{failure.message}" }
                            }
                            div { class: "form-actions",
                                button {
                                    r#type: "button",
                                    disabled: !mutation_pending.read().is_empty(),
                                    onclick: move |_| confirm_remove.set(false),
                                    "Cancel"
                                }
                                button {
                                    r#type: "button",
                                    disabled: !mutation_pending.read().is_empty(),
                                    onclick: {
                                        let project_id = context.project_id.clone();
                                        let items = selected_items.clone();
                                        move |_| {
                                            if items.is_empty() || !mutation_pending.read().is_empty() {
                                                return;
                                            }
                                            let requests = items.iter().map(|item| MutationRequest {
                                                item: item.clone(),
                                                patch: ResultPatch::clear_status(),
                                                operation: "remove from queue",
                                                close_detail: false,
                                            }).collect::<Vec<_>>();
                                            confirm_remove.set(false);
                                            run_mutations(project_id.clone(), requests, mutation_pending, mutation_error, refresh, selected, close_detail);
                                        }
                                    },
                                    if mutation_pending.read().is_empty() { "Confirm remove" } else { "Removing…" }
                                }
                            }
                        }
                    }
                    if show_analyze() {
                        div { class: "parity-dialog", role: "dialog", aria_modal: "true", aria_labelledby: "analyze-title",
                            h2 { id: "analyze-title", "Analyze Items" }
                            p { "Use an LLM to automatically suggest tags for the selected items." }
                            label { r#for: "analyze-model", "Model" }
                            input {
                                id: "analyze-model",
                                placeholder: "provider/model",
                                value: "{analyze_model}",
                                oninput: move |event| analyze_model.set(event.value())
                            }
                            p { "{analysis_item_count_label(selected_items.len())}" }
                            label { r#for: "analyze-prompt", "Instructions (optional)" }
                            textarea {
                                id: "analyze-prompt",
                                placeholder: "E.g., Focus on safety issues and factual errors",
                                rows: 3,
                                value: "{analyze_prompt}",
                                oninput: move |event| analyze_prompt.set(event.value())
                            }
                            if let Some(failure) = analyze_error.read().as_ref() {
                                div { class: "parity-error", role: "alert",
                                    p { "Analysis failed: {failure.message}" }
                                    button {
                                        r#type: "button",
                                        disabled: *analyze_pending.read(),
                                        onclick: {
                                            let project_id = context.project_id.clone();
                                            let request = failure.request.clone();
                                            move |_| run_analysis(project_id.clone(), request.clone(), analyze_pending, analyze_error, show_analyze, proposals, show_proposals)
                                        },
                                        "Retry"
                                    }
                                }
                            }
                            button { r#type: "button", disabled: *analyze_pending.read(), onclick: move |_| show_analyze.set(false), "Cancel" }
                            button {
                                r#type: "button",
                                disabled: analyze_model.read().trim().is_empty() || *analyze_pending.read(),
                                onclick: {
                                    let project_id = context.project_id.clone();
                                    let targets = selected_items.clone();
                                    move |_| {
                                        let model_id = analyze_model.read().trim().to_owned();
                                        if model_id.is_empty() || targets.is_empty() {
                                            return;
                                        }
                                        let request = AnalyzeRequest {
                                            model_id,
                                            prompt: analyze_prompt.read().trim().to_owned(),
                                            available_tags: tag_options(&targets),
                                            items: targets.clone(),
                                        };
                                        run_analysis(project_id.clone(), request, analyze_pending, analyze_error, show_analyze, proposals, show_proposals);
                                    }
                                },
                                if *analyze_pending.read() { "Analyzing…" } else { "Analyze" }
                            }
                        }
                    }
                    if show_proposals() {
                        div { class: "parity-dialog", role: "dialog", aria_modal: "true", aria_labelledby: "proposals-title",
                            h2 { id: "proposals-title", "Review Proposed Tags" }
                            p { "{proposal_selection_label}"
                            }
                            for (index, proposal) in proposals.read().iter().enumerate() {
                                div { key: "{proposal.item_id}", class: "review-proposal",
                                    input {
                                        r#type: "checkbox",
                                        aria_label: "Select proposal for {proposal.item_id}",
                                        checked: proposal.accepted,
                                        onchange: move |event| {
                                            proposals.write()[index].accepted = event.checked();
                                        }
                                    }
                                    p { class: "review-proposal-input",
                                        "{data.items.iter().find(|item| item.result.id == proposal.item_id).map(|item| input_preview(&item.result.input)).unwrap_or_else(|| proposal.item_id.clone())}"
                                    }
                                    ul {
                                        for (tag_index, tag) in proposal.tags.iter().enumerate() {
                                            li { key: "{tag}",
                                                input {
                                                    aria_label: "Rename tag {tag}",
                                                    value: "{tag}",
                                                    onchange: move |event| {
                                                        proposals.write()[index].tags[tag_index] = event.value();
                                                    },
                                                    onkeydown: move |event| {
                                                        if event.key() == Key::Escape && !proposal_pending() {
                                                            show_proposals.set(false);
                                                        }
                                                    },
                                                }
                                                button {
                                                    r#type: "button",
                                                    aria_label: "Remove tag {tag}",
                                                    onclick: {
                                                        let proposal_item_id = proposal.item_id.clone();
                                                        let tag = tag.clone();
                                                        move |_| {
                                                            if let Some(proposal) = proposals.write().iter_mut().find(|proposal| proposal.item_id == proposal_item_id) {
                                                                proposal.tags.retain(|candidate| candidate != &tag);
                                                            }
                                                        }
                                                    },
                                                    "Remove"
                                                }
                                            }
                                        }
                                    }
                                    if let Some(reason) = &proposal.reason {
                                        p { "{reason}" }
                                    }
                                }
                            }
                            if let Some(failure) = proposal_error.read().as_ref() {
                                div { class: "parity-error", role: "alert",
                                    p { "{failure.message}" }
                                    button {
                                        r#type: "button",
                                        disabled: *proposal_pending.read(),
                                        onclick: {
                                            let project_id = context.project_id.clone();
                                            let requests = failure.requests.clone();
                                            move |_| run_proposal_mutations(project_id.clone(), requests.clone(), proposal_pending, proposal_error, show_proposals, refresh)
                                        },
                                        "Retry"
                                    }
                                }
                            }
                            button {
                                r#type: "button",
                                disabled: *proposal_pending.read(),
                                onclick: move |_| show_proposals.set(false),
                                "Cancel"
                            }
                            button {
                                r#type: "button",
                                disabled: proposals.read().iter().all(|proposal| !proposal.accepted) || *proposal_pending.read(),
                                onclick: {
                                    let project_id = context.project_id.clone();
                                    let items = data.items.clone();
                                    move |_| {
                                        let requests = proposal_requests(&proposals.read(), &items);
                                        run_proposal_mutations(project_id.clone(), requests, proposal_pending, proposal_error, show_proposals, refresh);
                                    }
                                },
                                "{accept_proposals_label}"
                            }
                        }
                    }
                    if items.is_empty() {
                        if status == COMPLETE_STATUS {
                            EmptyState { message: "No completed reviews yet. Items marked as complete will appear here for auditing.".to_owned() }
                        } else {
                            EmptyState { message: "No items to review. When experiment results are flagged for review, they will appear here.".to_owned() }
                        }
                    } else {
                        table { class: "parity-table review-list",
                            thead { tr {
                                if status == REVIEW_STATUS {
                                    th {
                                        input {
                                            r#type: "checkbox",
                                            aria_label: "Select all",
                                            checked: all_selected,
                                            onchange: {
                                                let ids = items.iter().map(|item| item.result.id.clone()).collect::<Vec<_>>();
                                                move |_| {
                                                    if all_selected {
                                                        selected.set(BTreeSet::new());
                                                    } else {
                                                        selected.set(ids.iter().cloned().collect());
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                th { "Item ID" }
                                th { "Input" }
                                th { "Tags" }
                                th { "Scores" }
                            } }
                            tbody {
                                for item in &items {
                                    tr {
                                        key: "{item.result.id}",
                                        tabindex: 0,
                                        aria_label: "Review item {item.result.id}",
                                        onclick: {
                                            let context = context.clone();
                                            let navigator = navigator.clone();
                                            let id = item.result.id.clone();
                                            let featured = featured.clone();
                                            move |_| {
                                                let value = if featured == id { String::new() } else { id.clone() };
                                                let query = changed_query(&context, &[("review", Some(value))]);
                                                navigator.push(review_path(&context, query));
                                            }
                                        },
                                        onkeydown: {
                                            let context = context.clone();
                                            let navigator = navigator.clone();
                                            let id = item.result.id.clone();
                                            let featured = featured.clone();
                                            move |event| {
                                                if event.key() == Key::Enter {
                                                    let value = if featured == id { String::new() } else { id.clone() };
                                                    let query = changed_query(&context, &[("review", Some(value))]);
                                                    navigator.push(review_path(&context, query));
                                                }
                                            }
                                        },
                                        if status == REVIEW_STATUS {
                                            td {
                                                input {
                                                    r#type: "checkbox",
                                                    aria_label: "Select {item.result.id}",
                                                    checked: selected().contains(&item.result.id),
                                                    onclick: move |event| event.stop_propagation(),
                                                    onchange: {
                                                        let id = item.result.id.clone();
                                                        move |_| {
                                                            if selected().contains(&id) {
                                                                selected.write().remove(&id);
                                                            } else {
                                                                selected.write().insert(id.clone());
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        td { "{item.result.item_id}" }
                                        td { "{input_preview(&item.result.input)}" }
                                        td { "{result_tags(&item.result).join(\", \")}" }
                                        td {
                                            for (scorer, value) in &item.scores {
                                                span { key: "{scorer}", class: "review-score", "{scorer}: {value}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if let Some(item) = featured_item {
                        aside { class: "review-detail", aria_label: "Review item {item.result.id}",
                            header {
                                h2 { "Review item {item.result.id}" }
                                if let Some(index) = featured_index.filter(|index| *index > 0) {
                                    button {
                                        r#type: "button",
                                        aria_label: "Previous item",
                                        onclick: {
                                            let context = context.clone();
                                            let navigator = navigator.clone();
                                            let id = items[index - 1].result.id.clone();
                                            move |_| {
                                                let query = changed_query(&context, &[("review", Some(id.clone()))]);
                                                navigator.push(review_path(&context, query));
                                            }
                                        },
                                        "Previous"
                                    }
                                }
                                if let Some(index) = featured_index.filter(|index| index + 1 < items.len()) {
                                    button {
                                        r#type: "button",
                                        aria_label: "Next item",
                                        onclick: {
                                            let context = context.clone();
                                            let navigator = navigator.clone();
                                            let id = items[index + 1].result.id.clone();
                                            move |_| {
                                                let query = changed_query(&context, &[("review", Some(id.clone()))]);
                                                navigator.push(review_path(&context, query));
                                            }
                                        },
                                        "Next"
                                    }
                                }
                                button {
                                    r#type: "button",
                                    aria_label: "Close",
                                    onclick: {
                                        let context = context.clone();
                                        let navigator = navigator.clone();
                                        move |_| {
                                            let query = changed_query(&context, &[("review", None)]);
                                            navigator.push(review_path(&context, query));
                                        }
                                    },
                                    "Close"
                                }
                            }
                            Link {
                                to: experiment_path(&context.project_id, &item.result.experiment_id, Some(&item.result.item_id)),
                                "See experiment"
                            }
                            if let Some(trace_id) = item.result.trace_id.as_deref().filter(|id| !id.is_empty()) {
                                button {
                                    r#type: "button",
                                    aria_label: "See trace",
                                    title: "See trace",
                                    onclick: {
                                        let trace_id = trace_id.to_owned();
                                        move |_| open_trace.set(Some(trace_id.clone()))
                                    },
                                    "See trace"
                                }
                            }
                            button {
                                r#type: "button",
                                aria_label: "Copy item ID to clipboard",
                                title: "Copy item ID to clipboard",
                                onclick: {
                                    let item_id = item.result.item_id.clone();
                                    move |_| {
                                        if let Some(window) = web_sys::window() {
                                            let clipboard = window.navigator().clipboard();
                                            let _ = clipboard.write_text(&item_id);
                                        }
                                    }
                                },
                                "Copy item ID"
                            }
                            dl {
                                div { dt { "Item Id" } dd { "{item.result.item_id}" } }
                                div { dt { "Created" } dd { "{item.result.created_at}" } }
                                div { dt { "Status" } dd { span { class: status_class(item.result.status.as_deref().unwrap_or_default()), "{item.result.status.as_deref().unwrap_or_default()}" } } }
                                div {
                                    dt { "Tags" }
                                    dd {
                                        for tag in result_tags(&item.result) {
                                            span { key: "{tag}",
                                                "{tag}"
                                                if status == REVIEW_STATUS {
                                                    button {
                                                        r#type: "button",
                                                        aria_label: "Remove tag {tag}",
                                                        disabled: mutation_pending.read().contains(&item.result.id),
                                                        onclick: {
                                                            let item = item.clone();
                                                            let project_id = context.project_id.clone();
                                                            let tag = tag.clone();
                                                            move |_| {
                                                                let tags = result_tags(&item.result).into_iter().filter(|candidate| *candidate != tag).collect::<Vec<_>>();
                                                                let requests = tag_request(&item, tags, "update tags").into_iter().collect::<Vec<_>>();
                                                                run_mutations(project_id.clone(), requests, mutation_pending, mutation_error, refresh, selected, close_detail);
                                                            }
                                                        },
                                                        "Remove"
                                                    }
                                                }
                                            }
                                        }
                                        if status == REVIEW_STATUS {
                                            input {
                                                aria_label: "Add tag to {item.result.id}",
                                                placeholder: "Add tag",
                                                value: "{detail_tag}",
                                                oninput: move |event| detail_tag.set(event.value())
                                            }
                                            button {
                                                r#type: "button",
                                                disabled: detail_tag.read().trim().is_empty() || mutation_pending.read().contains(&item.result.id),
                                                onclick: {
                                                    let item = item.clone();
                                                    let project_id = context.project_id.clone();
                                                    move |_| {
                                                        let tag = detail_tag.read().trim().to_owned();
                                                        let tags = merge_tags(&result_tags(&item.result), std::slice::from_ref(&tag));
                                                        let requests = tag_request(&item, tags, "update tags").into_iter().collect::<Vec<_>>();
                                                        if !requests.is_empty() {
                                                            detail_tag.set(String::new());
                                                        }
                                                        run_mutations(project_id.clone(), requests, mutation_pending, mutation_error, refresh, selected, close_detail);
                                                    }
                                                },
                                                "Add tag"
                                            }
                                        }
                                    }
                                }
                            }
                            section { h3 { "Input" }, pre { "{payload(&item.result.input)}" } }
                            section { h3 { "Output" }, pre { "{payload(&item.result.output)}" } }
                            if !item.result.error.is_null() {
                                section { h3 { "Error" }, pre { "{payload(&item.result.error)}" } }
                            }
                            section { h3 { "Ground truth" }, pre { "{payload(&item.result.ground_truth.clone().unwrap_or(Value::Null))}" } }
                            section {
                                h3 { "Scores" }
                                for (scorer, value) in &item.scores {
                                    p { key: "{scorer}", "{scorer}: {value}" }
                                }
                            }
                            if status == REVIEW_STATUS {
                                button {
                                    r#type: "button",
                                    disabled: mutation_pending.read().contains(&item.result.id),
                                    onclick: {
                                        let item = item.clone();
                                        let project_id = context.project_id.clone();
                                        move |_| {
                                            let requests = vec![MutationRequest {
                                                item: item.clone(),
                                                patch: ResultPatch::status(COMPLETE_STATUS),
                                                operation: "mark as reviewed",
                                                close_detail: true,
                                            }];
                                            run_mutations(project_id.clone(), requests, mutation_pending, mutation_error, refresh, selected, close_detail);
                                        }
                                    },
                                    "Mark as reviewed"
                                }
                            }
                        }
                    }
                    if let Some(trace_id) = open_trace.read().clone() {
                        super::trace::TraceDetail {
                            key: "{trace_id}",
                            project_id: context.project_id.clone(),
                            trace_id,
                            on_close: move |_| open_trace.set(None),
                        }
                    }
                }
            }
        }
    }
}
