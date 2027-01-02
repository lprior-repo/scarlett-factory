use std::{
    cell::RefCell,
    pin::pin,
    rc::Rc,
    task::{Context, Poll, Waker},
};

use serde_json::{Value, json};

use super::{
    address,
    api::{Call, Client, Failure, Reply, Transport, Verb},
    edit::selected_block,
    list::empty_collection,
    model::{Direction, Draft, Form, PromptBlock, PromptPage, Source, VersionMark, version_mark},
    placeholders::{Piece, complete, matching, pieces, suggestions, typed_prefix},
    rules::{
        Group, History, ItemGroup, Joiner, Node, Operator, Rule, merge_key, parse_list, parse_value,
    },
    schema::{self, FieldType, Variable},
    search::{PageItem, matches, page_items, truncate},
    shortcut::{Ancestor, Press, Shortcut, Step, page_shortcut},
    values::{Entry, choices_shown, fixed_choices},
};

fn block_on<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("the scripted transport never waits"),
    }
}

struct Script {
    calls: RefCell<Vec<Call>>,
    replies: RefCell<Vec<(u16, Value)>>,
}

impl Transport for &Script {
    async fn send(&self, call: Call) -> Result<Reply, Failure> {
        self.calls.borrow_mut().push(call);
        let (status, body) = self.replies.borrow_mut().remove(0);
        Ok(Reply {
            status,
            body: body.to_string(),
        })
    }
}

fn script(replies: impl IntoIterator<Item = (u16, Value)>) -> Script {
    Script {
        calls: RefCell::default(),
        replies: RefCell::new(replies.into_iter().collect()),
    }
}

impl Script {
    fn client(&self) -> Client<&Self> {
        Client::new("factory/1", self)
    }

    fn sent(&self) -> Vec<(Verb, String, Option<Value>)> {
        self.calls
            .borrow()
            .iter()
            .map(|call| {
                assert_eq!(call.project, "factory/1");
                (call.verb, call.url.clone(), call.body.clone())
            })
            .collect()
    }
}

fn voice() -> Value {
    json!({
        "name": "Voice",
        "description": "How we sound",
        "content": "Be warm with {{plan}} customers.",
        "rules": {
            "operator": "AND",
            "conditions": [{ "field": "plan", "operator": "equals", "value": "pro" }]
        },
        "requestContextSchema": {
            "type": "object",
            "properties": { "plan": { "type": "string" } }
        }
    })
}

fn stored(id: &str) -> Value {
    let mut block = voice();
    block["id"] = json!(id);
    block["status"] = json!("draft");
    block["hasDraft"] = json!(true);
    block["activeVersionId"] = json!("v1");
    block["resolvedVersionId"] = json!("v2");
    block["updatedAt"] = json!("2026-12-01T10:00:00Z");
    block
}

fn voice_form() -> Form {
    Form::from_source(&serde_json::from_value::<Source>(voice()).unwrap())
}

fn version(id: &str, number: u32) -> Value {
    json!({ "id": id, "versionNumber": number, "createdAt": "2026-12-01T10:00:00Z", "name": "Voice", "content": "Hi" })
}

#[test]
fn list_requests_ask_for_fifty_blocks_a_page_in_the_chosen_order() {
    let page = json!({ "promptBlocks": [stored("a")], "total": 51 });
    let script = script([(200, page.clone()), (200, page.clone()), (200, page)]);
    let client = script.client();
    let first = block_on(client.blocks(0, None)).unwrap();
    block_on(client.blocks(1, Some(Direction::Desc))).unwrap();
    block_on(client.blocks(0, Some(Direction::Asc))).unwrap();
    assert_eq!((first.total, first.prompt_blocks[0].id.as_str()), (51, "a"));
    let urls: Vec<_> = script.sent().into_iter().map(|(_, url, _)| url).collect();
    assert_eq!(
        urls,
        [
            "/api/stored/prompt-blocks?page=0&perPage=50",
            "/api/stored/prompt-blocks?page=1&perPage=50&orderBy%5Bfield%5D=updatedAt&orderBy%5Bdirection%5D=DESC",
            "/api/stored/prompt-blocks?page=0&perPage=50&orderBy%5Bfield%5D=updatedAt&orderBy%5Bdirection%5D=ASC",
        ]
    );
}

#[test]
fn search_needs_every_term_in_the_name_or_description() {
    assert!(matches("", "Voice", None));
    assert!(matches("  VOICE warm ", "Brand voice", Some("Be warm")));
    assert!(matches("resume", "Résumé", None));
    assert!(!matches("voice cold", "Brand voice", Some("Be warm")));
}

#[test]
fn long_lists_fold_the_pages_away_from_the_current_one() {
    use PageItem::{Gap, Page};
    assert_eq!(page_items(0, 3), [Page(0), Page(1), Page(2)]);
    assert_eq!(
        page_items(10, 20),
        [Page(0), Gap, Page(9), Page(10), Page(11), Gap, Page(19)]
    );
    assert_eq!(truncate("éclair", 2), "éc…");
    assert_eq!(truncate("abc", 3), "abc");
}

fn on(tag: &str, role: Option<&str>, editable: Option<&str>) -> Vec<Ancestor> {
    vec![
        Ancestor {
            tag: tag.into(),
            role: role.map(Into::into),
            editable: editable.map(Into::into),
        },
        Ancestor {
            tag: "BODY".into(),
            role: None,
            editable: None,
        },
    ]
}

#[test]
fn c_creates_a_prompt_unless_something_else_takes_the_key() {
    let press = Press {
        key: "c",
        ..Press::default()
    };
    assert_eq!(
        page_shortcut(press, on("MAIN", None, None)),
        Some(Shortcut::Create)
    );
    assert_eq!(
        page_shortcut(press, on("DIV", None, Some("false"))),
        Some(Shortcut::Create)
    );
    for taken in [
        on("INPUT", None, None),
        on("TEXTAREA", None, None),
        on("SELECT", None, None),
        on("DIV", None, Some("")),
        on("DIV", Some("combobox"), None),
        on("DIALOG", None, None),
    ] {
        assert_eq!(page_shortcut(press, taken.clone()), None, "{taken:?}");
    }
    for ignored in [
        Press {
            modified: true,
            ..press
        },
        Press {
            composing: true,
            ..press
        },
        Press {
            handled: true,
            ..press
        },
        Press { key: "x", ..press },
    ] {
        assert_eq!(page_shortcut(ignored, on("MAIN", None, None)), None);
    }
}

#[test]
fn arrows_enter_the_list_at_the_active_row_then_step_within_it() {
    assert_eq!(Step::Next.target(2, 5, false), Some(2));
    assert_eq!(Step::Next.target(2, 5, true), Some(3));
    assert_eq!(Step::Next.target(4, 5, true), Some(4));
    assert_eq!(Step::Previous.target(0, 5, true), Some(0));
    assert_eq!(Step::PageDown.target(1, 30, true), Some(11));
    assert_eq!(Step::Last.target(1, 30, true), Some(29));
    assert_eq!(Step::Next.target(0, 0, true), None);
}

#[test]
fn create_sends_the_form_without_an_id() {
    let script = script([(200, stored("voice"))]);
    let created = block_on(script.client().create(&voice_form().params())).unwrap();
    assert_eq!(created.id, "voice");
    assert_eq!(
        script.sent(),
        [(
            Verb::Post,
            "/api/stored/prompt-blocks".into(),
            Some(voice())
        )]
    );
}

#[test]
fn an_untouched_new_prompt_sends_only_what_was_written() {
    let form = Form {
        name: "Voice".into(),
        content: "Be warm".into(),
        ..Form::default()
    };
    assert_eq!(
        serde_json::to_value(form.params()).unwrap(),
        json!({ "name": "Voice", "content": "Be warm" })
    );
}

#[test]
fn save_keeps_the_draft_and_publish_activates_the_latest_listed_version() {
    let script = script([
        (200, stored("a/b")),
        (200, stored("a/b")),
        (200, json!({ "versions": [version("v3", 3)] })),
        (200, json!({ "success": true })),
    ]);
    let client = script.client();
    let params = voice_form().params();
    let saved = block_on(client.save("a/b", &params)).unwrap();
    assert_eq!(saved.resolved_version_id.as_deref(), Some("v2"));
    block_on(client.publish("a/b", &params)).unwrap();
    let block = "/api/stored/prompt-blocks/a%2Fb";
    assert_eq!(
        script.sent(),
        [
            (Verb::Patch, block.into(), Some(voice())),
            (Verb::Patch, block.into(), Some(voice())),
            (
                Verb::Get,
                format!("{block}/versions?orderBy%5Bdirection%5D=DESC&perPage=1"),
                None
            ),
            (Verb::Post, format!("{block}/versions/v3/activate"), None),
        ]
    );
}

#[test]
fn publish_stops_when_the_save_fails_or_makes_no_version() {
    let params = voice_form().params();
    let refused = script([(409, json!({ "error": "Name taken" }))]);
    let error = block_on(refused.client().publish("a", &params)).unwrap_err();
    assert_eq!(
        (error.status(), error.to_string()),
        (Some(409), "Name taken".into())
    );
    assert_eq!(refused.sent().len(), 1);

    let empty = script([(200, stored("a")), (200, json!({ "versions": [] }))]);
    let error = block_on(empty.client().publish("a", &params)).unwrap_err();
    assert_eq!(error, Failure::NothingToPublish);
    assert_eq!(empty.sent().len(), 2);

    let unavailable = script([(200, stored("a")), (503, json!({ "error": "Unavailable" }))]);
    let error = block_on(unavailable.client().publish("a", &params)).unwrap_err();
    assert_eq!(error.status(), Some(503));
    assert_eq!(unavailable.sent().len(), 2);
}

#[test]
fn restoring_a_version_activates_it_without_saving() {
    let script = script([(200, json!({ "success": true }))]);
    block_on(script.client().activate("a", "v1")).unwrap();
    assert_eq!(
        script.sent(),
        [(
            Verb::Post,
            "/api/stored/prompt-blocks/a/versions/v1/activate".into(),
            None
        )]
    );
}

#[test]
fn a_refused_delete_says_why() {
    let script = script([
        (
            409,
            json!({ "error": { "message": "Used by agent Support" } }),
        ),
        (200, json!({ "success": true })),
    ]);
    let client = script.client();
    let error = block_on(client.delete("a")).unwrap_err();
    assert_eq!(error.to_string(), "Used by agent Support");
    block_on(client.delete("a")).unwrap();
    assert_eq!(
        script.sent()[1],
        (Verb::Delete, "/api/stored/prompt-blocks/a".into(), None)
    );
}

#[test]
fn used_by_reads_every_page_of_agents_and_matches_the_reference_id() {
    let reference = |id: &str| json!([{ "type": "prompt_block_ref", "id": id }]);
    let script = script([
        (
            200,
            json!({ "hasMore": true, "agents": [
                { "id": "one", "name": "Support", "instructions": reference("a") },
                { "id": "two", "instructions": reference("other") },
                { "id": "three", "instructions": "a" },
                { "id": "five", "instructions": [{ "type": "prompt_block", "id": "a" }] },
            ] }),
        ),
        (
            200,
            json!({ "hasMore": false, "agents": [{ "id": "four", "instructions": reference("a") }] }),
        ),
    ]);
    let users = block_on(script.client().agents_using("a")).unwrap();
    let labels: Vec<_> = users.iter().map(super::model::Agent::label).collect();
    assert_eq!(labels, ["Support", "four"]);
    assert_eq!(script.sent()[1].1, "/api/stored/agents?page=1&perPage=100");
}

#[test]
fn a_block_loads_its_draft_with_variables_and_conditions() {
    let script = script([(200, stored("a"))]);
    let block: PromptBlock = block_on(script.client().block("a")).unwrap();
    assert_eq!(
        script.sent()[0].1,
        "/api/stored/prompt-blocks/a?status=draft"
    );
    let form = Form::from_source(&block.source);
    let variables = form.variables.clone().unwrap();
    assert_eq!(variables[0].name, "plan");
    assert!(variables[0].optional);
    assert!(schema::has_properties(&form.schema().unwrap()));
    assert_eq!(form.rules.map(|rules| rules.count()), Some(1));
}

#[test]
fn variables_round_trip_through_the_request_context_schema() {
    let source = json!({
        "type": "object",
        "properties": {
            "plan": { "type": ["string", "null"], "description": "Plan name" },
            "team": { "type": "object", "properties": { "size": { "type": "number" } }, "required": ["size"] },
            "users": { "type": "array", "items": { "type": "object", "properties": { "role": { "type": "string" } } } }
        },
        "required": ["team"]
    });
    let mut variables = schema::variables(&source);
    assert_eq!(schema::to_schema(&variables), source);
    schema::add(&mut variables, &[2]);
    schema::update(&mut variables, &[2, 1], |variable| {
        variable.name = "active".into();
        variable.set_kind(FieldType::Boolean);
    });
    let edited = schema::to_schema(&variables);
    assert_eq!(
        edited["properties"]["users"]["items"]["properties"]["active"],
        json!({ "type": "boolean" })
    );
    assert_eq!(
        edited["properties"]["users"]["items"]["required"],
        json!(["active"])
    );
    schema::remove(&mut variables, &[2, 1]);
    assert_eq!(schema::to_schema(&variables), source);
}

#[test]
fn prompt_schema_round_trip_preserves_all_original_constraints() {
    let schema = json!({
        "type": ["object", "null"],
        "description": "Request context",
        "additionalProperties": false,
        "properties": {
            "count": {
                "type": "integer",
                "description": "Number of retries",
                "default": 2,
                "minimum": 0,
                "maximum": 8
            },
            "mode": {
                "type": "string",
                "enum": ["fast", "safe"],
                "default": "fast",
                "format": "enum",
                "examples": ["fast", "safe"]
            },
            "settings": {
                "type": "object",
                "additionalProperties": {"type": "string", "format": "uri"},
                "properties": {
                    "enabled": {"type": "boolean", "default": true},
                    "endpoint": {"type": "string", "format": "uri"}
                },
                "required": ["endpoint"]
            },
            "users": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "name": {"type": "string", "default": "anonymous"},
                        "tags": {"type": "array", "items": {"type": "string", "enum": ["a", "b"]}}
                    },
                    "required": ["name"]
                }
            }
        },
        "required": ["count", "users"]
    });
    let source = Source {
        name: "block".into(),
        description: None,
        content: "content".into(),
        request_context_schema: Some(schema.clone()),
        rules: None,
    };
    let mut form = Form::from_source(&source);
    assert_eq!(form.params().request_context_schema, Some(schema.clone()));

    schema::update(form.variables.as_mut().unwrap(), &[0], |variable| {
        variable.description = Some("Maximum retries".into());
    });
    let edited = form.params().request_context_schema.unwrap();
    assert_eq!(edited["additionalProperties"], json!(false));
    assert_eq!(edited["type"], schema["type"]);
    assert_eq!(
        edited["properties"]["count"]["description"],
        json!("Maximum retries")
    );
    assert_eq!(edited["properties"]["count"]["type"], json!("integer"));
    assert_eq!(edited["properties"]["count"]["default"], json!(2));
    assert_eq!(edited["properties"]["count"]["minimum"], json!(0));
    assert_eq!(edited["properties"]["count"]["maximum"], json!(8));
    assert_eq!(edited["properties"]["mode"], schema["properties"]["mode"]);
    assert_eq!(
        edited["properties"]["settings"],
        schema["properties"]["settings"]
    );
    assert_eq!(edited["properties"]["users"], schema["properties"]["users"]);
}

#[test]
fn string_rule_values_keep_their_input() {
    assert_eq!(Entry::String.read("123"), json!("123"));
    assert_eq!(Entry::String.read("true"), json!("true"));
    assert_eq!(
        Entry::StringList.read("123,true,null"),
        json!(["123", "true", "null"])
    );
}

#[test]
fn invalid_number_rule_values_block_the_save() {
    let source = Source {
        name: "block".into(),
        description: None,
        content: "content".into(),
        request_context_schema: Some(json!({
            "type": "object",
            "properties": {"count": {"type": "integer"}}
        })),
        rules: Some(
            serde_json::from_value(json!({
                "operator": "AND",
                "conditions": [{"field": "count", "operator": "equals", "value": "12abc"}]
            }))
            .unwrap(),
        ),
    };
    let mut draft = Draft::new(&source);
    assert!(draft.errors().rules.is_none());
    assert!(draft.submit().is_none());
    assert_eq!(
        draft.errors().rules.as_deref(),
        Some("Enter a valid number for count")
    );

    let mut draft = Draft::new(&Source {
        rules: Some(
            serde_json::from_value(json!({
                "operator": "AND",
                "conditions": [{"field": "count", "operator": "equals", "value": null}]
            }))
            .unwrap(),
        ),
        ..source.clone()
    });
    let submitted = draft.submit().expect("a stored null stays untouched");
    assert!(draft.errors().rules.is_none());
    assert_eq!(submitted.rules, draft.form.rules);

    let mut draft = Draft::new(&Source {
        rules: Some(
            serde_json::from_value(json!({
                "operator": "AND",
                "conditions": [{"field": "count", "operator": "equals", "value": 12}]
            }))
            .unwrap(),
        ),
        ..source.clone()
    });
    let submitted = draft.submit().expect("a numeric value saves");
    assert!(draft.errors().rules.is_none());
    assert_eq!(submitted.rules, draft.form.rules);
}

#[test]
fn changing_a_variable_kind_drops_constraints_that_no_longer_fit() {
    let schema = json!({
        "type": "object",
        "properties": {
            "count": {
                "type": "string",
                "description": "Retries",
                "enum": ["one", "two"],
                "minLength": 1,
                "format": "enum",
                "default": "one",
                "x-internal": true
            },
            "reference": {"$ref": "#/$defs/count", "description": "Reference"}
        }
    });
    let source = Source {
        name: "block".into(),
        description: None,
        content: "content".into(),
        request_context_schema: Some(schema),
        rules: None,
    };
    let mut form = Form::from_source(&source);
    let variables = form.variables.as_mut().unwrap();
    assert_eq!(variables[0].name, "count");
    schema::update(variables, &[0], |variable| {
        variable.set_kind(FieldType::Number)
    });
    schema::update(variables, &[1], |variable| {
        variable.set_kind(FieldType::Number)
    });
    let edited = form.params().request_context_schema.unwrap();
    assert_eq!(edited["properties"]["count"]["type"], json!("number"));
    assert_eq!(
        edited["properties"]["count"]["description"],
        json!("Retries")
    );
    assert_eq!(edited["properties"]["count"]["x-internal"], json!(true));
    let count = edited["properties"]["count"].as_object().unwrap();
    for key in ["enum", "minLength", "format", "default"] {
        assert!(!count.contains_key(key), "stale {key} remained");
    }
    let reference = edited["properties"]["reference"].as_object().unwrap();
    assert_eq!(reference.get("type"), Some(&json!("number")));
    assert_eq!(reference.get("description"), Some(&json!("Reference")));
    assert!(!reference.contains_key("$ref"));
}

#[test]
fn schema_edits_merge_renames_removals_reordering_and_additions() {
    let schema = json!({
        "type": "object",
        "properties": {
            "first": {"type": "string", "description": "First", "minLength": 1},
            "second": {"type": "integer", "minimum": 0},
            "third": {"type": "boolean", "default": true}
        },
        "required": ["first", "second"]
    });
    let source = Source {
        name: "block".into(),
        description: None,
        content: "content".into(),
        request_context_schema: Some(schema),
        rules: None,
    };
    let mut form = Form::from_source(&source);
    let variables = form.variables.as_mut().unwrap();
    variables[0].name = "renamed".into();
    variables.swap(1, 2);
    schema::remove(variables, &[2]);
    variables.push(Variable {
        name: "added".into(),
        kind: FieldType::Text,
        description: Some("Added".into()),
        ..Variable::default()
    });
    let edited = form.params().request_context_schema.unwrap();
    assert_eq!(
        edited,
        json!({
            "type": "object",
            "properties": {
                "renamed": {"type": "string", "description": "First", "minLength": 1},
                "third": {"type": "boolean", "default": true},
                "added": {"type": "string", "description": "Added"}
            },
            "required": ["renamed", "added"]
        })
    );
}

#[test]
fn nested_array_item_edits_and_reference_properties_keep_original_schema() {
    let schema = json!({
        "type": "object",
        "properties": {
            "users": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "name": {"type": "string", "default": "anonymous"},
                        "tags": {"type": "array", "items": {"type": "string", "enum": ["a", "b"]}}
                    },
                    "required": ["name"]
                }
            },
            "reference": {"$ref": "#/$defs/user", "description": "Before"}
        }
    });
    let source = Source {
        name: "block".into(),
        description: None,
        content: "content".into(),
        request_context_schema: Some(schema.clone()),
        rules: None,
    };
    let mut form = Form::from_source(&source);
    let variables = form.variables.as_mut().unwrap();
    let reference = variables
        .iter()
        .position(|v| v.name == "reference")
        .unwrap();
    let users = variables.iter().position(|v| v.name == "users").unwrap();
    schema::update(variables, &[users, 0], |variable| {
        assert_eq!(variable.name, "name");
        variable.description = Some("Display name".into());
    });
    schema::update(variables, &[reference], |variable| {
        variable.description = Some("After".into());
    });
    let edited = form.params().request_context_schema.unwrap();
    assert_eq!(edited["properties"]["users"]["minItems"], json!(1));
    assert_eq!(
        edited["properties"]["users"]["items"]["additionalProperties"],
        json!(false)
    );
    assert_eq!(
        edited["properties"]["users"]["items"]["required"],
        json!(["name"])
    );
    assert_eq!(
        edited["properties"]["users"]["items"]["properties"]["tags"],
        schema["properties"]["users"]["items"]["properties"]["tags"]
    );
    assert_eq!(
        edited["properties"]["users"]["items"]["properties"]["name"],
        json!({"type": "string", "default": "anonymous", "description": "Display name"})
    );
    assert_eq!(
        edited["properties"]["reference"],
        json!({"$ref": "#/$defs/user", "description": "After"})
    );
}

#[test]
fn a_clean_draft_rebase_carries_the_latest_original_schema() {
    let original = Source {
        name: "block".into(),
        description: None,
        content: "content".into(),
        request_context_schema: Some(json!({
            "type": "object",
            "properties": {"before": {"type": "string", "minLength": 2}}
        })),
        rules: None,
    };
    let latest = Source {
        description: Some("Latest description".into()),
        request_context_schema: Some(json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {"after": {"type": "integer", "minimum": 1}}
        })),
        ..original.clone()
    };
    let mut draft = Draft::new(&original);
    draft.refresh(&latest);
    assert_eq!(draft.form.variables, Form::from_source(&latest).variables);
    assert_eq!(
        draft.form.params().request_context_schema,
        latest.request_context_schema.clone()
    );
}

#[test]
fn a_nameless_variable_is_left_out() {
    let variables = [Variable::default()];
    assert_eq!(
        schema::to_schema(&variables),
        json!({ "type": "object", "properties": {} })
    );
}

#[test]
fn condition_fields_come_from_the_variables() {
    let schema = json!({ "type": "object", "properties": {
        "plan": { "type": "string", "enum": ["free", "pro"] },
        "team": { "type": "object", "properties": { "size": { "type": "number" } } }
    } });
    let levels = schema::field_levels(&schema, "team.size");
    let paths: Vec<Vec<&str>> = levels
        .iter()
        .map(|level| {
            level
                .options
                .iter()
                .map(|option| option.path.as_str())
                .collect()
        })
        .collect();
    assert_eq!(paths, [vec!["plan", "team"], vec!["team.size"]]);
    assert_eq!(levels[1].value, "team.size");
    let plan = schema::field_at(&schema, "plan").unwrap();
    assert_eq!(
        fixed_choices(&plan.kind, plan.choices.as_deref(), Operator::Equals),
        [json!("free"), json!("pro")]
    );
    assert!(fixed_choices(&plan.kind, plan.choices.as_deref(), Operator::Contains).is_empty());
}

#[test]
fn a_saved_value_the_field_no_longer_offers_stays_visible() {
    let shown = choices_shown(&[json!("free")], Some(&json!("gold")), false);
    let labels: Vec<_> = shown
        .iter()
        .map(|choice| (choice.label.as_str(), choice.selected))
        .collect();
    assert_eq!(labels, [("free", false), ("gold (unavailable)", true)]);
    assert!(
        !choices_shown(&[json!("free")], Some(&json!("")), false)
            .iter()
            .any(|choice| choice.selected)
    );
}

fn rule(field: &str) -> Node {
    Node::Rule(Rule {
        field: field.into(),
        ..Rule::default()
    })
}

#[test]
fn changing_an_operator_keeps_what_still_fits() {
    let one = Rule {
        field: "plan".into(),
        operator: Operator::Equals,
        value: Some(json!("pro")),
    };
    let many = one.clone().with_operator(Operator::In, None);
    assert_eq!(many.value, Some(json!(["pro"])));
    assert_eq!(many.with_operator(Operator::Equals, None), one);
    let exists = one.with_operator(Operator::Exists, None);
    assert_eq!(
        serde_json::to_value(exists).unwrap(),
        json!({ "field": "plan", "operator": "exists" })
    );
}

#[test]
fn an_array_field_asks_about_its_items() {
    let schema =
        json!({ "properties": { "tags": { "type": "array", "items": { "type": "string" } } } });
    let tags = schema::field_at(&schema, "tags");
    let quantified = Rule::default().with_field("tags".into(), tags.as_ref());
    assert_eq!(
        serde_json::to_value(quantified).unwrap(),
        json!({ "field": "tags", "operator": "some", "value": {
            "operator": "AND", "conditions": [{ "field": "", "operator": "equals", "value": "" }]
        } })
    );
}

#[test]
fn moving_a_rule_drops_the_group_it_empties() {
    let root = Group {
        operator: Joiner::And,
        conditions: vec![
            Node::Group(Group {
                operator: Joiner::Or,
                conditions: vec![rule("a")],
            }),
            rule("b"),
        ],
    };
    let (moved, landed) = root.moved(&[0, 0], &[], 2).unwrap();
    assert_eq!(moved.conditions, [rule("b"), rule("a")]);
    assert_eq!(landed, [1]);
    assert!(root.moved(&[0], &[0], 0).is_none());
}

#[test]
fn typing_one_value_is_one_step_to_undo() {
    let typed = |text: &str| Rule {
        field: "plan".into(),
        operator: Operator::Equals,
        value: Some(json!(text)),
    };
    let whole = |rule: Rule| {
        Some(Group {
            operator: Joiner::And,
            conditions: vec![Node::Rule(rule)],
        })
    };
    let mut history = History::default();
    for (before, after) in [("", "p"), ("p", "pr")] {
        history.record(
            whole(typed(before)),
            merge_key(&[0], &typed(before), &typed(after)),
        );
    }
    assert_eq!(history.undo(whole(typed("pr"))), Some(whole(typed(""))));
    assert!(!history.can_undo());
    assert_eq!(history.redo(whole(typed(""))), Some(whole(typed("pr"))));
}

#[test]
fn item_conditions_keep_their_shape_when_saved() {
    let saved = json!({ "operator": "OR", "conditions": [{ "field": "role", "operator": "equals", "value": null }] });
    let group = ItemGroup::read(Some(&saved)).unwrap();
    assert_eq!(group.into_value(), Some(saved));
}

#[test]
fn typed_values_become_the_json_they_look_like() {
    assert_eq!(parse_value(" 5 "), json!(5));
    assert_eq!(parse_value("2.5"), json!(2.5));
    assert_eq!(parse_value("true"), json!(true));
    assert_eq!(parse_value("NaN"), json!("NaN"));
    assert_eq!(parse_value("pro plan"), json!("pro plan"));
    assert_eq!(parse_list("a, 2,null"), json!(["a", 2, null]));
    assert_eq!(parse_list(" "), json!([]));
}

#[test]
fn placeholders_complete_from_the_variables() {
    let all = suggestions(&json!({ "properties": {
        "user": { "type": "object", "properties": { "name": { "type": ["string", "null"] } } }
    } }));
    let text = "Hi {{us}} there";
    assert_eq!(typed_prefix(&text[..7]), Some("us"));
    let found: Vec<_> = matching(&all, "US")
        .into_iter()
        .map(|entry| (entry.path.as_str(), entry.kind.as_str()))
        .collect();
    assert_eq!(found, [("user", "object"), ("user.name", "string | null")]);
    assert_eq!(
        complete(text, 7, "user.name"),
        Some(("Hi {{user.name}} there".into(), 14))
    );
    assert_eq!(complete("{{", 2, "user"), Some(("{{user}}".into(), 8)));
    assert_eq!(typed_prefix("Hi us"), None);
    assert_eq!(
        pieces("a {{b.c}} {{ d }}"),
        [
            Piece::Text("a "),
            Piece::Variable("{{b.c}}"),
            Piece::Text(" {{ d }}")
        ]
    );
}

#[test]
fn saved_response_survives_failed_reload_without_clobbering_later_edits() {
    let original: PromptBlock = serde_json::from_value(stored("a")).unwrap();
    let mut saved_json = stored("a");
    saved_json["name"] = json!("Saved name");
    saved_json["content"] = json!("Edited content");
    saved_json["updatedAt"] = json!("2026-12-02T10:00:00Z");
    let saved: PromptBlock = serde_json::from_value(saved_json).unwrap();
    let mut draft = Draft::new(&original.source);
    draft.form.content = "Edited content".into();
    let submitted = draft.submit().unwrap();
    draft.mark_saved(submitted);
    draft.form.content = "Typed during save".into();

    let selected =
        selected_block(Some((7, Rc::new(saved))), 7, Some(Rc::new(original)), true).unwrap();
    assert_eq!(selected.source.name, "Saved name");
    assert_eq!(selected.updated_at, "2026-12-02T10:00:00Z");
    draft.refresh(&selected.source);
    assert_eq!(draft.form.content, "Typed during save");
    assert!(draft.is_dirty());
}

#[test]
fn a_newer_successful_reload_replaces_the_saved_response() {
    let fetched: PromptBlock = serde_json::from_value(stored("fetched")).unwrap();
    let saved: PromptBlock = serde_json::from_value(stored("saved")).unwrap();
    let selected =
        selected_block(Some((7, Rc::new(saved))), 8, Some(Rc::new(fetched)), false).unwrap();
    assert_eq!(selected.id, "fetched");
}

#[test]
fn an_empty_first_server_page_shows_the_collection_empty_state() {
    let empty: PromptPage = serde_json::from_value(json!({
        "promptBlocks": [],
        "total": 0
    }))
    .unwrap();
    assert!(empty_collection(0, "", Some(&empty)));
    assert!(!empty_collection(1, "", Some(&empty)));
    assert!(!empty_collection(0, "", None));
}

#[test]
fn a_refetch_keeps_edits_and_takes_the_rest() {
    let source: Source = serde_json::from_value(voice()).unwrap();
    let mut draft = Draft::new(&source);
    assert!(!draft.is_dirty());
    draft.form.name = "Tone".into();
    draft.refresh(&Source {
        name: "Renamed".into(),
        content: "New text".into(),
        ..source
    });
    assert_eq!(draft.form.name, "Tone");
    assert_eq!(draft.form.content, "New text");
    assert!(draft.is_dirty());
}

#[test]
fn text_typed_during_a_save_stays_unsaved() {
    let mut draft = Draft::new(&serde_json::from_value(voice()).unwrap());
    draft.form.content = "One".into();
    let submitted = draft.submit().unwrap();
    draft.form.content = "Two".into();
    draft.mark_saved(submitted);
    assert!(draft.is_dirty());
    draft.form.content = "One".into();
    assert!(!draft.is_dirty());
}

#[test]
fn missing_fields_are_named_once_the_form_is_sent() {
    let mut draft = Draft::default();
    assert!(draft.errors().is_empty());
    assert!(draft.submit().is_none());
    assert_eq!(draft.errors().name, Some("Name is required"));
    assert_eq!(draft.errors().content, Some("Content is required"));
    draft.form.name = "n".repeat(101);
    draft.form.description = "d".repeat(501);
    assert_eq!(
        draft.errors().name,
        Some("Name must be 100 characters or less")
    );
    assert_eq!(
        draft.errors().description,
        Some("Description must be 500 characters or less")
    );
}

#[test]
fn only_versions_after_the_published_one_are_drafts() {
    let versions: Vec<super::model::Version> =
        serde_json::from_value(json!([version("c", 3), version("b", 2), version("a", 1)])).unwrap();
    let marks: Vec<_> = versions
        .iter()
        .map(|version| version_mark(&versions, version, Some("b")))
        .collect();
    assert_eq!(
        marks,
        [Some(VersionMark::Draft), Some(VersionMark::Published), None]
    );
}

#[test]
fn addresses_keep_ids_in_one_segment() {
    assert_eq!(
        address::edit("p", "a/b", Some("v 1")),
        "/factories/p/cms/prompts/a%2Fb/edit?versionId=v%201"
    );
    assert_eq!(
        address::list("p", Some(Direction::Desc)),
        "/factories/p/prompts?sort=updatedAt&dir=desc"
    );
    assert_eq!(
        address::agent("factory/1", "a/b"),
        crate::routes::Route::EditAgent {
            agent_id: "a/b".into(),
            section: Vec::new(),
            project: Some("factory/1".into()),
            versionId: None,
        }
    );
}
