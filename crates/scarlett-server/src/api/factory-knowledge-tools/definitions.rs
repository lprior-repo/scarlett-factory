use serde_json::{Value, json};

fn tool_definition(id: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    let mut schema = json!({"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":properties,"additionalProperties":false});
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    json!({"id": id, "description": description, "inputSchema": json!({"json": schema}).to_string(), "outputSchema": json!({"json": {"type":"object"}}).to_string(), "requireApproval": false})
}

pub(crate) fn knowledge_tool_definitions() -> Vec<Value> {
    vec![
        tool_definition("knowledge_page", "Write, move, merge or delete knowledge pages. op \"write\" edits with page or creates with name and scope; op \"move\" relocates; op \"merge\" merges page into into; op \"delete\" deletes (owner).", json!({
            "op":{"type":"string","enum":["write","move","merge","delete"]},
            "page":{"type":"string","minLength":1},"scope":{"type":"string","minLength":1},"parent":{"type":"string","minLength":1},
            "into":{"type":"string","minLength":1},"key":{"type":"string","minLength":1},"name":{"type":"string","minLength":1},
            "schema":{"type":"string"},"type":{"type":"string","minLength":1},"properties":{"type":"object"},
            "description":{"type":"string"},"occurredAt":{"type":["string","null"]},"body":{"type":"string"},
            "expectedVersion":{"type":"integer","minimum":1},
            "sequence":{"type":"object","properties":{"orderBy":{"type":"string","enum":["timeline","position"]},"itemSchema":{"type":"string"}},"required":["orderBy"]},
            "withChildren":{"type":"boolean"},"expectedPages":{"type":"integer","minimum":1},
            "before":{"type":"string"},"after":{"type":"string"},
            "range":{"type":"object","properties":{"start":{"type":"integer","minimum":1},"end":{"type":"integer","minimum":1}},"required":["start","end"]}
        }), &["op"]),
        tool_definition("knowledge_note", "Add, restamp or remove attributed notes. op \"add\" needs page and text; op \"restamp\" and \"remove\" need note.", json!({
            "op":{"type":"string","enum":["add","restamp","remove"]},"page":{"type":"string","minLength":1},
            "note":{"type":"string","minLength":1},"text":{"type":"string"},"when":{"type":"string"},
            "stamps":{"type":"array","items":{"type":"string"}},"mentions":{"type":"array","items":{"type":"string"}}
        }), &["op"]),
        tool_definition("knowledge_sequence", "Append, edit or remove items in a sequence page. op \"append\" creates an item; op \"edit\" and \"remove\" need item.", json!({
            "op":{"type":"string","enum":["append","edit","remove"]},"sequence":{"type":"string","minLength":1},
            "item":{"type":"string","minLength":1},"externalId":{"type":"string"},"occurredAt":{"type":"string"},
            "position":{"type":"string"},"type":{"type":"string"},"title":{"type":"string"},"body":{"type":"string"},
            "links":{"type":"array"},"properties":{"type":"object"},"expectedVersion":{"type":"integer","minimum":1}
        }), &["op","sequence"]),
        tool_definition("knowledge_pin", "Pin or unpin a page for audience scopes. Needs editor on the page's scope and on every audience scope.", json!({
            "op":{"type":"string","enum":["pin","unpin"]},"page":{"type":"string","minLength":1},
            "audience":{"type":"array","items":{"type":"string"},"minItems":1},"kind":{"type":"string","enum":["page","list"]},"depth":{"type":"integer","minimum":1,"maximum":10}
        }), &["op","page","audience"]),
    ]
}
