use serde_json::json;

use crate::kit::{until, World};

fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
}

fn labelled(label: &str) -> String {
    format!("//*[@aria-label='{label}']")
}

fn testid(id: &str) -> String {
    format!("//*[@data-testid='{id}']")
}

async fn seed_private_skill(world: &World) -> anyhow::Result<()> {
    let (status, reply) = world
        .api(
            "POST",
            Some(world.project),
            "/api/stored/skills",
            Some(&json!({
                "id": "e2e-private-skill",
                "name": "E2E Private Skill",
                "description": "hidden from the library",
                "instructions": "Stay quiet.",
                "visibility": "private",
                "files": []
            })),
        )
        .await?;
    anyhow::ensure!(
        (200..300).contains(&status),
        "seed private skill answered {status}: {reply}"
    );
    Ok(())
}

pub async fn skill_list_searches_stars_and_opens(world: &World) -> anyhow::Result<()> {
    seed_private_skill(world).await?;
    world.goto("/agent-builder/skills").await?;
    world.settled().await?;
    world.wait_text("E2E Skill").await?;
    world.wait_text("E2E Private Skill").await?;
    world
        .find(&testid("skill-builder-private-visibility-icon"))
        .await?;

    world.fill(&by_id("skill-search"), "seeded skill").await?;
    world.wait_text("E2E Skill").await?;
    world.wait_no_text("E2E Private Skill").await?;
    world
        .fill(&by_id("skill-search"), "no such seeded skill")
        .await?;
    world.wait_text("No skills match your search").await?;
    world.fill(&by_id("skill-search"), "").await?;
    world.wait_text("E2E Private Skill").await?;

    let alpha = "//li[.//a[contains(@href,'/agent-builder/skills/e2e-skill/edit')]]";
    let mark = world.mark().await?;
    world
        .click(&format!("{alpha}//button[@aria-label='Star skill']"))
        .await?;
    until("the skill favorite to persist", || async {
        Ok((world
            .sent(mark, "PUT", "/api/stored/skills/e2e-skill/favorite")
            .await?
            == 1
            && world
                .count(&format!("{alpha}//button[@aria-label='Unstar skill']"))
                .await?
                == 1)
            .then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    world
        .find(&format!("{alpha}//button[@aria-label='Unstar skill']"))
        .await?;

    world
        .click(
            "//ul[@aria-label='Skills']//a[contains(@href,'/agent-builder/skills/e2e-skill/edit')]",
        )
        .await?;
    world
        .wait_path("/agent-builder/skills/e2e-skill/edit")
        .await?;
    world.wait_text("Say hello.").await
}

pub async fn skill_view_edit_toggle_and_favorite(world: &World) -> anyhow::Result<()> {
    seed_private_skill(world).await?;
    world.goto("/agent-builder/skills/e2e-skill/view").await?;
    world.settled().await?;
    world.wait_text("E2E Skill").await?;
    let mark = world.mark().await?;
    world.click(&button("Star")).await?;
    until("the view page favorite to persist", || async {
        Ok((world
            .sent(mark, "PUT", "/api/stored/skills/e2e-skill/favorite")
            .await?
            == 1
            && world.count(&button("Unstar")).await? == 1)
            .then_some(()))
    })
    .await?;
    world.click(&labelled("Switch to Edit mode")).await?;
    world
        .wait_path("/agent-builder/skills/e2e-skill/edit")
        .await?;
    world.wait_text("Say hello.").await?;
    world.click(&labelled("Switch to View mode")).await?;
    world
        .wait_path("/agent-builder/skills/e2e-skill/view")
        .await?;
    world.wait_text("E2E Skill").await?;

    world.goto("/agent-builder/favorite").await?;
    world.settled().await?;
    world.click(&by_id("collection-tab-skills")).await?;
    until("the favorites skills tab to be selected", || async {
        Ok((world
            .attribute(&by_id("collection-tab-skills"), "aria-selected")
            .await?
            .as_deref()
            == Some("true"))
        .then_some(()))
    })
    .await?;
    world.wait_text("E2E Skill").await?;
    world.click(&button("★")).await?;
    world.wait_text("No favorite skills yet").await?;
    world.reload().await?;
    world.settled().await?;
    world.click(&by_id("collection-tab-skills")).await?;
    world.wait_text("No favorite skills yet").await
}

pub async fn skill_visibility_change_updates_view(world: &World) -> anyhow::Result<()> {
    seed_private_skill(world).await?;
    world
        .goto("/agent-builder/skills/e2e-private-skill/edit")
        .await?;
    world.settled().await?;
    world.wait_text("Stay quiet.").await?;
    world.wait_text("Visibility: private").await?;
    world.click(&labelled("Change visibility")).await?;
    world
        .find(&testid("skill-builder-visibility-dialog"))
        .await?;
    let mark = world.mark().await?;
    world
        .click(&testid("skill-builder-visibility-confirm"))
        .await?;
    until("the visibility patch", || async {
        Ok((world
            .sent(mark, "PATCH", "/api/stored/skills/e2e-private-skill")
            .await?
            >= 1)
            .then_some(()))
    })
    .await?;
    world.wait_text("Visibility: public").await?;
    world.reload().await?;
    world.settled().await?;
    world.goto("/agent-builder/library").await?;
    world.settled().await?;
    world.wait_text("E2E Private Skill").await?;
    world
        .goto("/agent-builder/skills/e2e-private-skill/view")
        .await?;
    world.settled().await?;
    world.wait_text("Stay quiet.").await?;
    anyhow::ensure!(
        world.count("//*[@aria-label='Private skill']").await? == 0,
        "a public skill must not show a private badge"
    );
    world.goto("/agent-builder/library").await?;
    world.settled().await?;
    world.click(&by_id("collection-tab-skills")).await?;
    world.wait_text("E2E Private Skill").await
}

fn button(label: &str) -> String {
    format!("//button[starts-with(normalize-space(.),'{label}')]")
}
