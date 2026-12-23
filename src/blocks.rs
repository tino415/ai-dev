use crate::block_view::{
    block_view, composer_card, live, policy_text, session_i_last_ran_in, state_badge,
};
use crate::core::{Core, UNKNOWN_SESSION};
use crate::html::{Section, blocks_page, esc, page};
use crate::model::Block;
use std::collections::BTreeSet;
use std::fmt::Write;

pub const GONE: &str = "This block is gone. Only the last 100 are kept.";

pub fn new_block(core: &Core) -> String {
    let chosen = session_i_last_ran_in(&core.one_off_blocks_oldest_first());
    page(
        "New block",
        Section::Queue,
        &composer_card(core.changes_so_far(), &core.session_defs(), chosen, "/new"),
    )
}

pub fn home(core: &Core, session: Option<&str>) -> String {
    let version = core.changes_so_far();
    let filter = session
        .map(|s| format!("&amp;session={s}"))
        .unwrap_or_default();
    let list = list(core, session, None);
    page(
        "Blocks",
        Section::Queue,
        &format!(
            r#"<div hx-ext="sse" sse-connect="/events?since={version}{filter}">{STALE}{list}</div>"#
        ),
    )
}

const STALE: &str = r#"<div hidden data-stale sse-swap="stale" hx-swap="none"></div>"#;

pub async fn detail(core: &Core, block: &Block, session: Option<&str>, version: u64) -> String {
    let list = list(core, session, Some(&block.id));
    let body = block_view(version, core, block);
    let status = session_line(core, &block.session).await;
    let filter = session
        .map(|s| format!("&amp;session={s}"))
        .unwrap_or_default();
    let back = session.map(|s| format!("?session={s}")).unwrap_or_default();
    blocks_page(
        block.name.as_deref().unwrap_or("Block"),
        "",
        Section::Queue,
        &format!(
            r#"<div class="layout" hx-ext="sse" sse-connect="/events?since={version}&amp;id={id}{filter}">{STALE}<aside>{list}</aside><main><p><a href="/{back}">← Blocks</a></p>{status}{body}</main></div>"#,
            id = block.id
        ),
    )
}

pub async fn session_line(core: &Core, session: &str) -> String {
    let name = esc(session);
    let live = live("session-line", "session-line", core.changes_so_far());
    let startable = match core.startable_session(session) {
        Ok(startable) => startable,
        Err(unknown) if unknown == UNKNOWN_SESSION => {
            return format!(r#"<div {live} class="sline">{name} · session deleted</div>"#);
        }
        Err(cannot_start) => {
            return format!(
                r#"<div {live} class="sline">{name} · <span class="err">{}</span></div>"#,
                esc(&cannot_start)
            );
        }
    };
    let running = core.is_running(session).await;
    let status = if running { "running" } else { "stopped" };
    let link = if running {
        format!(
            r#" · <a href="/sessions/{name}/terminal" target="_blank" rel="noopener">Terminal ↗</a>"#
        )
    } else {
        String::new()
    };
    format!(
        r#"<div {live} class="sline">{name} {status} · {}{link}</div>"#,
        policy_text(&startable.settings)
    )
}

pub fn list(core: &Core, session: Option<&str>, selected: Option<&str>) -> String {
    let live = live("blocks", "blocks", core.changes_so_far());
    let blocks = core.one_off_blocks_oldest_first();
    let mut sessions: BTreeSet<_> = core.session_defs().into_iter().map(|d| d.name).collect();
    sessions.extend(blocks.iter().map(|b| b.session.clone()));
    let mut chips = String::new();
    for choice in std::iter::once(None).chain(sessions.iter().map(|s| Some(s.as_str()))) {
        let class = if choice == session { "on" } else { "" };
        let href = choice.map(|s| format!("?session={s}")).unwrap_or_default();
        write!(
            chips,
            r#"<a href="/{href}" class="{class}">{}</a>"#,
            esc(choice.unwrap_or("all"))
        )
        .unwrap();
    }
    let mut rows = String::new();
    let query = session.map(|s| format!("?session={s}")).unwrap_or_default();
    for block in blocks
        .iter()
        .rev()
        .filter(|b| session.is_none_or(|s| b.session == s))
    {
        let (badge, state) = state_badge(block);
        let class = if selected == Some(&block.id) {
            "r sel"
        } else {
            "r"
        };
        let label = block
            .name
            .as_deref()
            .or_else(|| block.code.lines().next())
            .unwrap_or("Untitled");
        write!(rows,r#"<a class="{class}" href="/b/{}{query}"><b>{}</b><span class="to">→ {}</span><span class="state {badge}">{state}</span></a>"#,block.id,esc(label),esc(&block.session)).unwrap();
    }
    if rows.is_empty() {
        rows.push_str(r#"<p class="note">No blocks yet.</p>"#)
    }
    format!(
        r#"<section {live}><div class="find"><div class="chips">{chips}</div><a href="/new">+ New block</a></div><div class="rows">{rows}</div></section>"#
    )
}
