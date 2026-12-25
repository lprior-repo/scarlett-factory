//! Browser regression for the mounted board run-queue popover against the real
//! server serving the Dioxus bundle. Mutations are restricted to an opted-in
//! disposable DB behind the `SCARLETT_DISPOSABLE_DB=1` gate.
//!
//! Lab prerequisites: the server's database must carry
//! `crates/scarlett-server/tests/fixtures/project-storage-fixtures.sql` followed by
//! `crates/scarlett-server/tests/fixtures/sql/factory-run-queue-fixtures.sql`, which seed project
//! `a1000000-0000-4000-8000-000000000001` with one claimed leased
//! `signalActivity` run (no work item), one interactive waiting reply, and
//! three automated waiting runs including one expired-lease row and one
//! missing-card row.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::browser::{Browser, Element, Fault, Read, parse_port, ready, resolve_ui_base, watch};
use crate::client::require_disposable;

const ATTEMPTS: usize = 300;
const QUEUE_PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
const QUEUE_CARD: &str = "72000000-0000-4000-8000-000000000002";
const POPULATED_QUEUE_LABEL: &str = "4 queued (3 automated, 1 reply), 1 claimed";
const TRIGGER: &str = ".run-queue-trigger";
const OPEN_MENU: &str = "#board-run-queue-menu:popover-open";
const LOADED_MENU: &str = "#board-run-queue-menu:popover-open[data-ready='true']";
const SECTIONS: [&str; 3] = [
    "Replies waiting",
    "Waiting for a run slot, oldest first",
    "Claimed by a worker",
];
const MISSING_CARD_TITLE: &str = "Card no longer on the board";

#[derive(Debug)]
struct QueueStatus {
    unavailable: bool,
    feed_connected: bool,
    trigger_label: Option<String>,
    badges: usize,
}

struct MenuState {
    text: String,
    checks: [(&'static str, bool); 6],
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let ui_port = parse_args(args)?;
    require_disposable()?;
    let ui_base = resolve_ui_base(ui_port)?;
    let browser = Browser::start()?;
    queue_flow(&browser, &ui_base)?;
    browser.close()?;
    println!("PASS run-queue popover backlog/leased browser regression");
    Ok(())
}

fn parse_args(args: &[String]) -> Result<Option<u16>, String> {
    let mut port = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(value) = arg.strip_prefix("--ui-port=") {
            port = Some(parse_port(value)?);
        } else if arg == "--ui-port" {
            let value = iter
                .next()
                .ok_or_else(|| "--ui-port requires a value".to_owned())?;
            port = Some(parse_port(value)?);
        } else {
            return Err(format!("unrecognized argument: {arg}"));
        }
    }
    Ok(port)
}

fn queue_flow(browser: &Browser, ui_base: &str) -> Result<(), String> {
    let work_url = format!("{ui_base}/factories/{QUEUE_PROJECT}/work");
    browser.navigate(&work_url)?;
    let (text, label) = watch(
        ATTEMPTS,
        "the run-queue trigger did not render for a project with claimed and waiting runs",
        || {
            let trigger = browser.one(TRIGGER)?;
            let text = browser.rendered_text(&trigger)?;
            let label = browser
                .attribute(&trigger, "aria-label")?
                .ok_or(Fault::NotReady)?;
            ready(!text.trim().is_empty())?;
            Ok((text, label))
        },
    )?;
    if !text.contains("4 queued") {
        return Err(format!(
            "trigger text did not report the four queued runs: {text:?}"
        ));
    }
    if label != POPULATED_QUEUE_LABEL {
        return Err(format!(
            "trigger aria-label did not report just the project queue and claims: {label:?}"
        ));
    }

    click(browser, TRIGGER)?;
    let menu = watch(
        ATTEMPTS,
        "the run-queue popover did not open after clicking the trigger",
        || read_menu(browser),
    )?;
    check_menu(&menu)?;

    let card_url = format!(
        "{ui_base}/factories/{QUEUE_PROJECT}/work?item={QUEUE_CARD}"
    );
    browser.navigate(&card_url)?;
    check_metadata_refresh(browser, &card_url)?;
    check_queue_read_recovery(browser, &work_url)
}

fn read_menu(browser: &Browser) -> Read<MenuState> {
    let menu = browser.one(LOADED_MENU)?;
    let headings = browser.all_in(&menu, "h2")?;
    let titles = headings
        .iter()
        .map(|heading| browser.text_content(heading))
        .collect::<Read<Vec<_>>>()?;
    let sections = headings
        .iter()
        .map(|heading| section_runs(browser, heading))
        .collect::<Read<Vec<_>>>()?;
    let replies = section_rows(&sections, 0);
    let automated = section_rows(&sections, 1);
    let claimed = section_rows(&sections, 2);
    let claimed_reply = match claimed {
        [run] => {
            browser.text_content(run)?.contains("Reply from a person")
                && position(browser, run)?.is_none()
        }
        _ => false,
    };
    let expired_lease = match automated.get(1) {
        Some(run) => {
            browser.text_content(run)?.contains("Reopened issue card")
                && position(browser, run)?.as_deref() == Some("#2")
        }
        None => false,
    };
    let mut failed_listed = false;
    for detail in browser.all_in(&menu, ".run-queue-details span")? {
        failed_listed |= browser.text_content(&detail)? == "failed";
    }
    let text = browser.rendered_text(&menu)?;
    let checks = [
        (
            "sections in order",
            sections.iter().take(3).all(Option::is_some)
                && titles.iter().map(String::as_str).take(3).eq(SECTIONS),
        ),
        (
            "two fallback titles, for the claimed run and the missing-card run",
            text.matches(MISSING_CARD_TITLE).count() == 2,
        ),
        ("claimed reply without a position", claimed_reply),
        (
            "no extra status sections, no failed decision",
            !failed_listed
                && (titles.len() == 3
                    || (titles.len() == 4
                        && titles.last().map(String::as_str) == Some("Server slot usage"))),
        ),
        ("expired lease waiting second", expired_lease),
        (
            "positions by lane",
            positions(browser, replies)? == ["#1"]
                && positions(browser, automated)? == ["#1", "#2", "#3"],
        ),
    ];
    Ok(MenuState { text, checks })
}

fn section_runs(browser: &Browser, heading: &Element) -> Read<Option<Vec<Element>>> {
    match browser.next_sibling(heading)? {
        Some(list) => browser.children(&list).map(Some),
        None => Ok(None),
    }
}

fn section_rows(sections: &[Option<Vec<Element>>], index: usize) -> &[Element] {
    sections
        .get(index)
        .and_then(Option::as_ref)
        .map_or(&[], Vec::as_slice)
}

fn position(browser: &Browser, run: &Element) -> Read<Option<String>> {
    match browser.all_in(run, ".run-queue-position")?.first() {
        Some(position) => browser.text_content(position).map(Some),
        None => Ok(None),
    }
}

fn positions(browser: &Browser, runs: &[Element]) -> Read<Vec<String>> {
    runs.iter()
        .map(|run| position(browser, run).map(Option::unwrap_or_default))
        .collect()
}

fn check_menu(menu: &MenuState) -> Result<(), String> {
    match menu.checks.iter().find(|(_, passed)| !passed) {
        Some((name, _)) => Err(format!(
            "popover missing {name:?}; text was: {:?}",
            menu.text
        )),
        None => Ok(()),
    }
}

fn read_queue_status(browser: &Browser) -> Read<QueueStatus> {
    browser.one(".phase .cards li")?;
    let header = browser.one(".board-header")?;
    let mut unavailable = false;
    for status in browser.all_in(&header, "[role=status]")? {
        unavailable |= browser.rendered_text(&status)?.trim() == "Run queue unavailable";
    }
    let connection = browser.one_in(&header, ".connection")?;
    let trigger_label = match browser.all_in(&header, TRIGGER)?.first() {
        Some(trigger) => Some(
            browser
                .attribute(trigger, "aria-label")?
                .ok_or(Fault::NotReady)?,
        ),
        None => None,
    };
    Ok(QueueStatus {
        unavailable,
        feed_connected: browser.rendered_text(&connection)?.trim() == "Live",
        trigger_label,
        badges: browser.all(".run-queue-badge")?.len(),
    })
}

fn check_queue_read_recovery(browser: &Browser, work_url: &str) -> Result<(), String> {
    browser
        .devtools("Network.enable", &json!({}))
        .map_err(String::from)?;
    let block = |urls: Value| {
        browser
            .devtools("Network.setBlockedURLs", &json!({"urls": urls}))
            .map_err(String::from)
    };
    block(json!([format!(
        "*/web/factory/projects/{QUEUE_PROJECT}/run-queue"
    )]))?;
    browser.navigate(work_url)?;
    let status = watch(
        ATTEMPTS,
        "a blocked queue read did not report unavailable with a healthy board feed",
        || {
            let status = read_queue_status(browser)?;
            ready(status.unavailable && status.feed_connected)?;
            Ok(status)
        },
    )?;
    if status.trigger_label.is_some() || status.badges != 0 {
        return Err(format!("an unreadable queue published status: {status:?}"));
    }
    block(json!([]))?;
    click(browser, "[data-testid=retry-run-queue]")?;
    watch(
        ATTEMPTS,
        "retry did not restore the real queue and badges after unblocking its request",
        || {
            let status = read_queue_status(browser)?;
            ready(
                status.trigger_label.as_deref() == Some(POPULATED_QUEUE_LABEL)
                    && status.badges > 0
                    && !status.unavailable,
            )
        },
    )
}

fn check_metadata_refresh(browser: &Browser, card_url: &str) -> Result<(), String> {
    watch(ATTEMPTS, "the initial queue did not load", || {
        browser.one(TRIGGER)
    })?;
    let original = watch(
        ATTEMPTS,
        "the card title input did not load",
        || {
            let input = browser.one("#card-title")?;
            let title = browser.value(&input)?;
            ready(!title.is_empty())?;
            Ok(title)
        },
    )?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("clock is before the epoch: {error}"))?
        .as_millis();
    let title = format!("Queue refresh {stamp}");
    let result = update_title_and_check(browser, &title);
    let restore = restore_title(browser, card_url, &original, &title);
    match (result, restore) {
        (Err(error), Err(restore_error)) => {
            Err(format!("{error}; title restoration also failed: {restore_error}"))
        }
        (Err(error), _) => Err(error),
        (Ok(()), Err(error)) => Err(error),
        (Ok(()), Ok(())) => Ok(()),
    }
}

fn update_title_and_check(browser: &Browser, title: &str) -> Result<(), String> {
    watch(ATTEMPTS, "the card title input did not load", || {
        let input = browser.one("#card-title")?;
        browser.replace_text(&input, title)?;
        ready(browser.value(&input)? == title)
    })?;
    click(browser, ".card-metadata button[type=submit]")?;
    watch(ATTEMPTS, "the card title save was not confirmed", || {
        for status in browser.all(".card-metadata [role=status]")? {
            if browser.text_content(&status)? == "Saved" {
                return Ok(());
            }
        }
        ready(false)
    })?;
    click(browser, TRIGGER)?;
    let rows = format!(
        "//*[@id='board-run-queue-menu']//*[contains(concat(' ',normalize-space(@class),' '),' run-queue-menu-run ')][node()[1][string(.)='{title}']]"
    );
    watch(
        ATTEMPTS,
        "the queue did not display the saved title in both waiting rows",
        || {
            browser.one(OPEN_MENU)?;
            ready(browser.all_by_xpath(&rows)?.len() == 2)
        },
    )
}

fn restore_title(
    browser: &Browser,
    card_url: &str,
    original: &str,
    updated: &str,
) -> Result<(), String> {
    browser.navigate(card_url)?;
    let save = watch(
        ATTEMPTS,
        "the card title input did not reload for restoration",
        || {
            let input = browser.one("#card-title")?;
            let current = browser.value(&input)?;
            if current == original {
                return Ok(false);
            }
            ready(current == updated)?;
            browser.replace_text(&input, original)?;
            ready(browser.value(&input)? == original)?;
            Ok(true)
        },
    )?;
    if save {
        watch(ATTEMPTS, "the card title restore save was not clickable", || {
            let button = browser.one(".card-metadata button[type=submit]")?;
            browser.click(&button)
        })?;
        watch(ATTEMPTS, "the card title restoration was not confirmed", || {
            for status in browser.all(".card-metadata [role=status]")? {
                if browser.text_content(&status)? == "Saved" {
                    return Ok(());
                }
            }
            ready(false)
        })?;
    }
    Ok(())
}

fn click(browser: &Browser, selector: &str) -> Result<(), String> {
    browser
        .one(selector)
        .and_then(|element| browser.click(&element))
        .map_err(|fault| format!("could not click {selector}: {}", String::from(fault)))
}
