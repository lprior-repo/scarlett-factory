use crate::kit::{testid, until, World};

const SIDEBAR: &str = "//aside//nav//a";
const LAUNCHER: &str = "//button[contains(@class,'command-launcher')]";
const OPTION: &str = "//li[@role='option']";

async fn problems(world: &World, entry: &str) -> anyhow::Result<Vec<String>> {
    world.settled().await?;
    let mut found = Vec::new();
    let path = world.path().await?;
    let body = world.body_text().await?;
    if world.count(&testid("factory-picker")).await? > 0 {
        found.push(format!("{entry} ({path}) shows the project picker"));
    }
    let title = match world.text_of("(//h1)[1]").await {
        Ok(text) => text.trim().to_owned(),
        Err(_) => String::new(),
    };
    if title.is_empty() {
        found.push(format!("{entry} ({path}) has no title"));
    }
    let alerts = world
        .ui
        .evaluate("[...document.querySelectorAll('[role=alert]')].map(e => e.innerText.trim()).join(' | ')")
        .await?;
    let alerts = alerts.as_str().unwrap_or_default();
    if !alerts.is_empty() {
        found.push(format!("{entry} ({path}) shows an alert: {alerts}"));
    }
    for needle in [
        "Could not load",
        "Couldn't load",
        "Failed to load",
        "Page not found",
    ] {
        if body.contains(needle) {
            found.push(format!("{entry} ({path}) says {needle:?}"));
        }
    }
    Ok(found)
}

async fn back(world: &World) -> anyhow::Result<()> {
    world.ui.evaluate("history.back()").await?;
    world.settled().await?;
    Ok(())
}

async fn open_home(world: &World) -> anyhow::Result<()> {
    world.goto(&format!("/factories/{}", world.project)).await?;
    world.settled().await?;
    world.find(LAUNCHER).await?;
    Ok(())
}

pub async fn every_menu_entry_opens_a_working_screen(world: &World) -> anyhow::Result<()> {
    let mut found = Vec::new();

    open_home(world).await?;
    let total = world.count(SIDEBAR).await?;
    anyhow::ensure!(total > 5, "the sidebar lists only {total} links");
    let mut labels = Vec::new();
    for index in 1..=total {
        let label = world.text_of(&format!("({SIDEBAR})[{index}]")).await?;
        labels.push(label.trim().to_owned());
    }
    for (offset, label) in labels.iter().enumerate() {
        let xpath = format!("({SIDEBAR})[{}]", offset + 1);
        if world.count(&xpath).await? == 0 {
            found.push(format!("sidebar link {label:?} vanished"));
            open_home(world).await?;
            continue;
        }
        world.click(&xpath).await?;
        found.extend(problems(world, &format!("sidebar {label:?}")).await?);
        open_home(world).await?;
    }

    world.click(LAUNCHER).await?;
    world.find(OPTION).await?;
    let commands = world.count(OPTION).await?;
    anyhow::ensure!(
        commands > 5,
        "the command palette lists only {commands} commands"
    );
    let mut names = Vec::new();
    for index in 1..=commands {
        let name = world.text_of(&format!("({OPTION})[{index}]")).await?;
        names.push(name.trim().to_owned());
    }
    world.ui.press_key("Escape").await?;
    for (offset, name) in names.iter().enumerate() {
        world.click(LAUNCHER).await?;
        let xpath = format!("({OPTION})[{}]", offset + 1);
        until("the palette option", || async {
            Ok((world.count(&xpath).await? > 0).then_some(()))
        })
        .await?;
        world.click(&xpath).await?;
        found.extend(problems(world, &format!("palette {name:?}")).await?);
        open_home(world).await?;
    }

    world.click(&testid("factory-switcher-toggle")).await?;
    world.find(&testid("factory-option")).await?;
    let options = world.count(&testid("factory-option")).await?;
    anyhow::ensure!(
        options >= 3,
        "the switcher lists {options} factories, expected the three seeded ones"
    );
    world.click(&testid("factory-switcher-toggle")).await?;
    for index in 1..=options {
        world.click(&testid("factory-switcher-toggle")).await?;
        let xpath = format!("({})[{index}]", testid("factory-option"));
        let name = world.text_of(&xpath).await?;
        world.click(&xpath).await?;
        found.extend(problems(world, &format!("switcher {:?}", name.trim())).await?);
        open_home(world).await?;
    }
    world.click(&testid("factory-switcher-toggle")).await?;
    world.click(&testid("new-factory-option")).await?;
    found.extend(problems(world, "switcher New factory").await?);
    back(world).await?;

    anyhow::ensure!(
        found.is_empty(),
        "menu entries that do not work:\n{}",
        found.join("\n")
    );
    Ok(())
}
