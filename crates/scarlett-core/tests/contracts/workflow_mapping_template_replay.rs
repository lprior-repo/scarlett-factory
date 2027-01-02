use scarlett_core::contracts::workflow_mapping_template::{
    TemplateContext, collect_template_step_ids, resolve_template, template_reads_state,
    traverse_mapping_path, validate_template,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

fn context<'a>(
    input_data: Option<&'a Value>,
    init_data: Option<&'a Value>,
    state: Option<&'a Value>,
    request_context: &'a Map<String, Value>,
) -> TemplateContext<'a> {
    TemplateContext {
        input_data,
        init_data,
        state,
        request_context,
    }
}

#[test]
fn validates_known_namespaces_and_preserves_exact_diagnostics() {
    let valid = "${inputData.a} ${initData.b} ${state.c} ${requestContext.key} ${stepResults.stepA} ${stepResults.stepA.path}";
    assert_eq!(validate_template(valid), Ok(()));
    assert_eq!(validate_template("no placeholders here"), Ok(()));
    assert_eq!(
        validate_template("x ${} y").map_err(|error| error.to_string()),
        Err("Template placeholder #1 (${}) in 'x ${} y' has empty or whitespace-padded contents. Use ${<scope>.<path>} with no surrounding whitespace.".to_owned())
    );
    assert_eq!(
        validate_template("${foo.bar}").map_err(|error| error.to_string()),
        Err("Template placeholder #1 (${foo.bar}) in '${foo.bar}' references unknown namespace \"foo\". Use one of: inputData, initData, state, requestContext, stepResults.".to_owned())
    );
    assert_eq!(
        validate_template("${requestContext}").map_err(|error| error.to_string()),
        Err("Template placeholder #1 (${requestContext}) in '${requestContext}' requires a request-context key — use ${requestContext.<key>}.".to_owned())
    );
    assert_eq!(
        validate_template("${ inputData.a }").map_err(|error| error.to_string()),
        Err("Template placeholder #1 (${ inputData.a }) in '${ inputData.a }' has empty or whitespace-padded contents. Use ${<scope>.<path>} with no surrounding whitespace.".to_owned())
    );
    assert_eq!(
        validate_template("${\u{feff}inputData.a}").map_err(|error| error.to_string()),
        Err("Template placeholder #1 (${\u{feff}inputData.a}) in '${\u{feff}inputData.a}' has empty or whitespace-padded contents. Use ${<scope>.<path>} with no surrounding whitespace.".to_owned())
    );
    assert!(validate_template("${stepResults.}").is_err());
}

#[test]
fn resolves_each_scope_including_precedence_and_literal_text() -> Result<(), &'static str> {
    let input = json!({"name":"Berlin", "nested":{"deep":"value"}});
    let init = json!({"city":"Paris"});
    let state = json!({"phase":"draft"});
    let request = json!({"userId":"u-1", "dotted.key":"kept-literal"});
    let request_context = request.as_object().ok_or("request context is an object")?;
    let outputs = BTreeMap::from([("stepA".to_owned(), json!({"text":"hello"}))]);
    let result = resolve_template(
        "literal City=${initData.city} name=${inputData.name} phase=${state.phase} user=${requestContext.userId} nested=${inputData.nested.deep} step=${stepResults.stepA.text}",
        context(Some(&input), Some(&init), Some(&state), request_context),
        &outputs,
    );
    assert_eq!(
        result,
        Ok(
            "literal City=Paris name=Berlin phase=draft user=u-1 nested=value step=hello"
                .to_owned()
        )
    );
    assert_eq!(
        resolve_template(
            "${requestContext.dotted.key}",
            context(None, None, None, request_context),
            &BTreeMap::new(),
        ),
        Ok("kept-literal".to_owned())
    );
    Ok(())
}

#[test]
fn literal_dollar_prefix_survives_template_substitution() {
    let input = json!({"amount": 42});
    assert_eq!(
        resolve_template(
            "total=$${inputData.amount}",
            context(Some(&input), None, None, &Map::new()),
            &BTreeMap::new(),
        ),
        Ok("total=$42".to_owned())
    );
}

#[test]
fn coerces_primitives_and_json_encodes_compound_values() {
    let data = json!({
        "string":"text",
        "true":true,
        "false":false,
        "number":1.25,
        "null":null,
        "object":{"ordinary":"é\u{0001}", "10":9007199254740993_u64, "2":1e40, "01":"\t\""},
        "array":["x",-0.0,null,{"2":2,"1":1.0}],
        "items":[{"text":"zero"},{"text":"one"}],
        "negativeZero":-0.0
    });
    let actual = resolve_template(
        "${inputData.string}|${inputData.true}|${inputData.false}|${inputData.number}|${inputData.negativeZero}|[${inputData.null}]|[${inputData.absent}]|${inputData.object}|${inputData.array}|${inputData.items.1.text}|${inputData.items.length}",
        context(Some(&data), None, None, &Map::new()),
        &BTreeMap::new(),
    );
    assert_eq!(
        actual,
        Ok(r#"text|true|false|1.25|0|[]|[]|{"2":1e+40,"10":9007199254740992,"ordinary":"é\u0001","01":"\t\""}|["x",0,null,{"1":1,"2":2}]|one|2"#.to_owned())
    );
    assert_eq!(
        resolve_template(
            "literal ${inputData.string",
            context(Some(&data), None, None, &Map::new()),
            &BTreeMap::new(),
        ),
        Ok("literal ${inputData.string".to_owned())
    );
}

#[test]
fn keeps_nullish_path_values_empty_but_rejects_missing_step_output_and_primitive_traversal() {
    let data = json!({"present":null, "primitive":"name"});
    let request = Map::new();
    assert_eq!(
        resolve_template(
            "[${inputData.present}] [${inputData.missing}]",
            context(Some(&data), None, None, &request),
            &BTreeMap::new(),
        ),
        Ok("[] []".to_owned())
    );
    let failure = resolve_template(
        "${stepResults.failed}",
        context(None, None, None, &request),
        &BTreeMap::from([("failed".to_owned(), Value::Null)]),
    );
    assert_eq!(
        failure.map_err(|error| error.to_string()),
        Err("Template placeholder #1 (${stepResults.failed}) in '${stepResults.failed}' references stepResults.failed but step \"failed\" has no successful output (not run yet, not registered, failed, or produced no output).".to_owned())
    );
    let failure = traverse_mapping_path(Some(&data), "primitive.oops", "my label");
    assert_eq!(
        failure.map_err(|error| error.to_string()),
        Err("Invalid path primitive.oops in my label".to_owned())
    );
    assert_eq!(
        resolve_template(
            "${inputData.missing.child}",
            context(Some(&data), None, None, &request),
            &BTreeMap::new(),
        )
        .map_err(|error| error.to_string()),
        Err("Invalid path missing.child in Template placeholder #1 (${inputData.missing.child}) in '${inputData.missing.child}'".to_owned())
    );
}

#[test]
fn missing_step_reference_is_rejected() {
    let outputs = BTreeMap::from([("known".to_owned(), json!({"value": "present"}))]);
    let result = resolve_template(
        "${stepResults.missing.value}",
        context(None, None, None, &Map::new()),
        &outputs,
    );
    assert!(matches!(&result, Err(error) if error.to_string().contains("references stepResults.missing but step \"missing\" has no successful output")));
    assert_eq!(
        resolve_template(
            "${stepResults.known.value}",
            context(None, None, None, &Map::new()),
            &outputs,
        ),
        Ok("present".to_owned())
    );
}

#[test]
fn extracts_step_references_and_state_reads_in_placeholder_order() {
    let template = "${stepResults.first.x} literal ${state.foo} ${stepResults.second} ${state}";
    assert_eq!(collect_template_step_ids(template), vec!["first", "second"]);
    assert!(template_reads_state(template));
    assert!(!template_reads_state("${inputData.state}"));
    assert_eq!(
        collect_template_step_ids("${stepResults.} ${inputData.x}"),
        Vec::<&str>::new()
    );
}
