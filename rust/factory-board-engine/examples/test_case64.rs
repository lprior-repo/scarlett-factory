use factory_board_engine::card_facts::card_rule_facts;
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let item = json!({
        "title": "Fix bug",
        "externalSource": {
            "type": "incident",
            "integrationId": "slack",
            "externalId": "7",
            "workspaceId": null,
            "url": "https://gitlab.example/grp/proj/-/merge_requests/7"
        },
        "metadata": {
            "labels": ["", "a"],
            "assignees": [{ "name": "bob" }, "carol"],
            "author": "open",
            "creator": "acme/app#3",
            "identifier": "closed",
            "state": "ENG",
            "openPullRequestNumber": 1.5
        }
    });

    let item_obj = item.as_object().ok_or("item must be an object")?;
    let facts = card_rule_facts(item_obj);

    println!("item.key: {:?}", facts.get("item.key"));
    println!("item.state: {:?}", facts.get("item.state"));

    Ok(())
}
