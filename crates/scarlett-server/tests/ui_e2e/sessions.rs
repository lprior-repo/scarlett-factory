use uuid::Uuid;

use crate::e2e_support::Reply;
use crate::kit::{button, until, World};

pub async fn new_session_from_a_card_reaches_a_thread(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let card = world.seed("flow_card_id")?;
    let draft = Uuid::new_v4();
    world
        .goto(&format!("/factories/{project}/cards/{card}/new/{draft}"))
        .await?;
    until("the session to start or report why not", || async {
        let text = world.body_text().await?;
        Ok((text.contains("/user/threads/") || !text.contains("Starting session")).then_some(()))
    })
    .await?;
    let path = world.path().await?;
    let text = world.body_text().await?;
    anyhow::ensure!(
        path.contains("/user/threads/") || text.contains("Open repository settings"),
        "a new card session must open a thread or point at repository settings, saw {path}"
    );
    Ok(())
}

pub async fn session_answers_with_the_scripted_reply(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let draft = Uuid::new_v4();
    world
        .provider
        .script([Reply::text("Session reply from the fake provider.")]);
    world
        .goto(&format!("/factories/{project}/user/new/{draft}"))
        .await?;
    until("the session thread", || async {
        Ok(world.path().await?.contains("/user/threads/").then_some(()))
    })
    .await?;
    world.settled().await?;
    world
        .fill("//*[@id='session-message']", "Say something")
        .await?;
    let mark = world.mark().await?;
    world.click(&button("Send message")).await?;
    world
        .wait_text("Session reply from the fake provider.")
        .await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/").await? >= 1,
        "sending must reach the server"
    );
    world.reload().await?;
    world.settled().await?;
    world.wait_text("Say something").await?;
    world
        .wait_text("Session reply from the fake provider.")
        .await?;
    anyhow::ensure!(world.provider.pending() == 0, "the provider was not asked");
    Ok(())
}
