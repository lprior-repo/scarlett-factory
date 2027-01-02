use crate::kit::{World, button};

pub async fn knowledge_tree_page_search_and_activity(world: &World) -> anyhow::Result<()> {
    let project = world.project.to_string();
    for sql in [
        "INSERT INTO scarlett_knowledge_instances (org_id,project_id,knowledge_key,id) VALUES ('local',$1,'main','kb')",
        "INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,parent_id,is_scope,name,position,description,body) VALUES ('local',$1,'main','support','support',NULL,TRUE,'Support','10',NULL,NULL),('local',$1,'main','refunds','support','support',FALSE,'Refunds','10','Refund help','Refund policy body')",
        "INSERT INTO scarlett_knowledge_notes (org_id,project_id,instance_key,id,page_id,text,mentions) VALUES ('local',$1,'main','n1','refunds','Refund search text',ARRAY['support'])",
    ] {
        sqlx::query(sql).bind(&project).execute(&world.pool).await?;
    }
    world
        .goto(&format!("/factories/{}/knowledge", world.project))
        .await?;
    world.settled().await?;
    world.find("//*[@data-testid='factory-knowledge']").await?;
    world.wait_text("Support").await?;
    world
        .click("//button[@aria-label='Browse Support']")
        .await?;
    world.wait_text("Refunds").await?;
    world.click("//button[@aria-label='Open Refunds']").await?;
    world.wait_text("Refund policy body").await?;
    world.wait_text("Refund search text").await?;

    world
        .fill("//*[@id='knowledge-search']", "Refund search")
        .await?;
    world.click(&button("Search")).await?;
    world
        .find("//ul[contains(@class,'knowledge-hits')]//li[contains(.,'Refund search text')]")
        .await?;
    world
        .click("//ul[contains(@class,'knowledge-hits')]//li[contains(.,'Refund search text')]//button[normalize-space(.)='Open']")
        .await?;
    world.wait_text("Refund policy body").await?;

    world
        .fill("//*[@id='knowledge-search']", "zzz-nothing-matches")
        .await?;
    world.click(&button("Search")).await?;
    world.wait_text("No matches.").await?;

    world
        .goto(&format!("/factories/{}/knowledge", world.other))
        .await?;
    world.settled().await?;
    world.wait_no_text("Support").await?;
    world.wait_no_text("Refund policy body").await
}
