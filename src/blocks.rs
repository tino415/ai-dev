use crate::block_view::{block_view, live, policy_text};
use crate::core::{Core, UNKNOWN_SESSION};
use crate::html::{Section, blocks_page, esc, page};
use crate::model::{Block, BlockState, ReadDecision};
use std::collections::BTreeSet;
use std::fmt::Write;

pub const GONE: &str = "This block is gone. Only the last 100 are kept.";

const EMPTY_QUEUE: &str = "Nothing is waiting. An agent's blocks show up here.";

pub fn home(core: &Core, session: Option<&str>) -> String {
    let version = core.changes_so_far();
    let filter = session
        .map(|s| format!("&amp;session={s}"))
        .unwrap_or_default();
    let list = list(core, session, None);
    page(
        "Queue",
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
            r#"<div class="layout" hx-ext="sse" sse-connect="/events?since={version}&amp;id={id}{filter}">{STALE}<aside>{list}</aside><main><a class="back" href="/{back}">← Queue</a>{status}{body}</main></div>"#,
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
            return format!(r#"<div {live} class="sline"><b>{name}</b> · session deleted</div>"#);
        }
        Err(cannot_start) => {
            return format!(
                r#"<div {live} class="sline"><b>{name}</b> · <span class="err">{}</span></div>"#,
                esc(&cannot_start)
            );
        }
    };
    let running = core.is_running(session).await;
    let status = if running {
        r#"<span class="on">running</span>"#
    } else {
        "stopped"
    };
    let link = if running {
        format!(
            r#" · <a href="/sessions/{name}/terminal" target="_blank" rel="noopener">Terminal ↗</a>"#
        )
    } else {
        String::new()
    };
    format!(
        r#"<div {live} class="sline"><b>{name}</b> {status} · {}{link}</div>"#,
        policy_text(&startable.settings)
    )
}

pub fn list(core: &Core, session: Option<&str>, selected: Option<&str>) -> String {
    let live = live("blocks", "blocks", core.changes_so_far());
    let blocks = core.one_off_blocks_oldest_first();
    let chips = session_chips(core, &blocks, session);
    let newest_first: Vec<&Block> = blocks
        .iter()
        .rev()
        .filter(|b| session.is_none_or(|s| b.session == s))
        .collect();
    let query = session.map(|s| format!("?session={s}")).unwrap_or_default();
    let queue = queue_by_group(&newest_first, &query, selected);
    format!(
        r#"<section {live}><div class="find"><div class="chips">{chips}</div></div>{queue}</section>"#
    )
}

fn queue_by_group(newest_first: &[&Block], query: &str, selected: Option<&str>) -> String {
    let groups: String = QueueGroup::IN_ORDER
        .iter()
        .map(|group| group_html(*group, newest_first, query, selected))
        .collect();
    if groups.is_empty() {
        return format!(
            r#"<div class="empty"><span class="big">No blocks yet.</span><span class="mono">{EMPTY_QUEUE}</span></div>"#
        );
    }
    format!(r#"<div class="qlist">{groups}</div>"#)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum QueueGroup {
    AsksToRun,
    WaitsForRead,
    Running,
    Ran,
}

impl QueueGroup {
    const IN_ORDER: [QueueGroup; 4] = [
        QueueGroup::AsksToRun,
        QueueGroup::WaitsForRead,
        QueueGroup::Running,
        QueueGroup::Ran,
    ];

    fn of(block: &Block) -> Option<QueueGroup> {
        match (block.state, block.read) {
            (BlockState::Pending | BlockState::Saved, _) => Some(QueueGroup::AsksToRun),
            (BlockState::Finished | BlockState::Failed, ReadDecision::Undecided) => {
                Some(QueueGroup::WaitsForRead)
            }
            (BlockState::Queued | BlockState::Running, _) => Some(QueueGroup::Running),
            (BlockState::Finished | BlockState::Failed | BlockState::Rejected, _) => {
                Some(QueueGroup::Ran)
            }
            (BlockState::Deleted, _) => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            QueueGroup::AsksToRun => "Asks to run",
            QueueGroup::WaitsForRead => "Waits for read",
            QueueGroup::Running => "Running",
            QueueGroup::Ran => "Ran",
        }
    }

    fn key(self) -> &'static str {
        match self {
            QueueGroup::AsksToRun => "asks",
            QueueGroup::WaitsForRead => "waits",
            QueueGroup::Running => "running",
            QueueGroup::Ran => "ran",
        }
    }
}

fn group_html(group: QueueGroup, blocks: &[&Block], query: &str, selected: Option<&str>) -> String {
    let rows: Vec<String> = blocks
        .iter()
        .filter(|block| QueueGroup::of(block) == Some(group))
        .map(|block| queue_row(group, block, query, selected))
        .collect();
    if rows.is_empty() {
        return String::new();
    }
    format!(
        r#"<details class="grp" data-group="{key}" open><summary><span>{name}</span><span class="cnt">{count}</span></summary><div class="rows q">{rows}</div></details>"#,
        key = group.key(),
        name = group.name(),
        count = rows.len(),
        rows = rows.concat(),
    )
}

fn queue_row(group: QueueGroup, block: &Block, query: &str, selected: Option<&str>) -> String {
    let selected = if selected == Some(block.id.as_str()) {
        " sel"
    } else {
        ""
    };
    let label = block
        .name
        .as_deref()
        .or_else(|| block.code.lines().next())
        .unwrap_or("Untitled");
    format!(
        r#"<a class="r {rail}{selected}" href="/b/{id}{query}"><span><b>{label}</b><span class="to">→ {session}</span></span>{state}</a>"#,
        rail = rail(group, block),
        id = block.id,
        label = esc(label),
        session = esc(&block.session),
        state = row_state(group, block),
    )
}

fn rail(group: QueueGroup, block: &Block) -> &'static str {
    match group {
        QueueGroup::AsksToRun | QueueGroup::Running => "p",
        QueueGroup::WaitsForRead => "w",
        QueueGroup::Ran if block.state == BlockState::Failed => "f",
        QueueGroup::Ran if block.state == BlockState::Rejected => "x",
        QueueGroup::Ran => "d",
    }
}

fn row_state(group: QueueGroup, block: &Block) -> String {
    if group == QueueGroup::Running {
        return r#"<span class="state st s-proposed"><span class="spin"></span></span>"#
            .to_string();
    }
    let words = state_words_the_group_does_not_say(block);
    if words.is_empty() {
        return String::new();
    }
    let badge = match block.state {
        BlockState::Failed => "s-bad",
        BlockState::Pending => "s-proposed",
        _ => "s-draft",
    };
    format!(
        r#"<span class="state st {badge}">{}</span>"#,
        words.join(" · ")
    )
}

fn state_words_the_group_does_not_say(block: &Block) -> Vec<&'static str> {
    let mut words = Vec::new();
    if block.state == BlockState::Pending && block.rerun_ask.is_some() {
        words.push("asks to run again");
    }
    if block.state == BlockState::Failed {
        words.push("failed");
    }
    if block.read == ReadDecision::Hidden && block.state.has_ended() {
        words.push("kept hidden");
    }
    if block.state == BlockState::Rejected {
        words.push("rejected");
    }
    words
}

fn session_chips(core: &Core, blocks: &[Block], session: Option<&str>) -> String {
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
    chips
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Home, LastRun, RerunAsk};
    use BlockState::*;
    use ReadDecision::*;

    fn agents_block(name: &str, state: BlockState, read: ReadDecision) -> Block {
        let mut block = Block::new(Home::OneOff, "sh", "true", "agent-a");
        block.name = Some(name.to_string());
        block.state = state;
        block.read = read;
        block
    }

    fn asked_to_run_again(name: &str) -> Block {
        let mut block = agents_block(name, Pending, Undecided);
        block.rerun_ask = Some(RerunAsk {
            by: "agent-a".to_string(),
            why: "to see it again".to_string(),
            last_run: LastRun {
                state: Finished,
                output: Some("ok".to_string()),
                read: Released,
                typed_into: false,
                columns: None,
            },
            newer_one_offs: Vec::new(),
        });
        block
    }

    fn group_names(html: &str) -> Vec<&str> {
        html.split("<summary><span>")
            .skip(1)
            .map(|rest| rest.split("</span>").next().unwrap())
            .collect()
    }

    fn row_state_of(block: &Block) -> String {
        row_state(QueueGroup::of(block).unwrap(), block)
    }

    #[test]
    fn each_state_puts_a_block_in_its_group() {
        let groups = [
            (Pending, Undecided),
            (Finished, Undecided),
            (Failed, Undecided),
            (Queued, Undecided),
            (Running, Undecided),
            (Finished, Released),
            (Finished, Hidden),
            (Failed, Released),
            (Failed, Hidden),
            (Rejected, Undecided),
            (Saved, Undecided),
        ]
        .map(|(state, read)| QueueGroup::of(&agents_block("b", state, read)));

        assert_eq!(
            groups,
            [
                Some(QueueGroup::AsksToRun),
                Some(QueueGroup::WaitsForRead),
                Some(QueueGroup::WaitsForRead),
                Some(QueueGroup::Running),
                Some(QueueGroup::Running),
                Some(QueueGroup::Ran),
                Some(QueueGroup::Ran),
                Some(QueueGroup::Ran),
                Some(QueueGroup::Ran),
                Some(QueueGroup::Ran),
                Some(QueueGroup::AsksToRun),
            ]
        );
    }

    #[test]
    fn the_groups_that_need_an_action_come_first() {
        let ran = agents_block("ran", Finished, Released);
        let running = agents_block("running", Running, Undecided);
        let waits = agents_block("waits", Finished, Undecided);
        let asks = agents_block("asks", Pending, Undecided);

        let html = queue_by_group(&[&ran, &running, &waits, &asks], "", None);

        assert_eq!(
            group_names(&html),
            ["Asks to run", "Waits for read", "Running", "Ran"]
        );
    }

    #[test]
    fn a_group_with_no_block_is_not_drawn() {
        let ran = agents_block("ran", Finished, Released);
        let rejected = agents_block("rejected", Rejected, Undecided);

        let html = queue_by_group(&[&ran, &rejected], "", None);

        assert_eq!(group_names(&html), ["Ran"]);
        assert!(!html.contains("data-group=\"asks\""), "{html}");
    }

    #[test]
    fn a_group_shows_its_count_and_its_rows_newest_first() {
        let newer = agents_block("disk", Pending, Undecided);
        let older = agents_block("load", Pending, Undecided);

        let html = queue_by_group(&[&newer, &older], "?session=sh", Some(&older.id));

        assert_eq!(
            html,
            format!(
                "<div class=\"qlist\"><details class=\"grp\" data-group=\"asks\" open><summary><span>Asks to run</span><span class=\"cnt\">2</span></summary>\
<div class=\"rows q\"><a class=\"r p\" href=\"/b/{newer}?session=sh\"><span><b>disk</b><span class=\"to\">→ sh</span></span></a>\
<a class=\"r p sel\" href=\"/b/{older}?session=sh\"><span><b>load</b><span class=\"to\">→ sh</span></span></a></div></details></div>",
                newer = newer.id,
                older = older.id,
            )
        );
    }

    #[test]
    fn a_row_shows_a_state_word_only_where_its_group_does_not_say_it() {
        let words = [
            agents_block("asks", Pending, Undecided),
            asked_to_run_again("again"),
            agents_block("waits", Finished, Undecided),
            agents_block("waits-failed", Failed, Undecided),
            agents_block("released", Finished, Released),
            agents_block("failed", Failed, Released),
            agents_block("hidden", Finished, Hidden),
            agents_block("rejected", Rejected, Undecided),
        ]
        .map(|block| row_state_of(&block));

        assert_eq!(
            words,
            [
                "",
                "<span class=\"state st s-proposed\">asks to run again</span>",
                "",
                "<span class=\"state st s-bad\">failed</span>",
                "",
                "<span class=\"state st s-bad\">failed</span>",
                "<span class=\"state st s-draft\">kept hidden</span>",
                "<span class=\"state st s-draft\">rejected</span>",
            ]
        );
    }

    #[test]
    fn a_running_row_shows_a_spinner_in_place_of_a_word() {
        let running = agents_block("running", Running, Undecided);
        let queued = agents_block("queued", Queued, Undecided);

        assert_eq!(
            [row_state_of(&running), row_state_of(&queued)],
            [
                "<span class=\"state st s-proposed\"><span class=\"spin\"></span></span>",
                "<span class=\"state st s-proposed\"><span class=\"spin\"></span></span>",
            ]
        );
    }

    #[test]
    fn a_failed_block_in_ran_has_the_red_rail() {
        let rails = [
            agents_block("failed", Failed, Released),
            agents_block("finished", Finished, Released),
            agents_block("rejected", Rejected, Undecided),
            agents_block("waits-failed", Failed, Undecided),
        ]
        .map(|block| rail(QueueGroup::of(&block).unwrap(), &block));

        assert_eq!(rails, ["f", "d", "x", "w"]);
    }

    #[test]
    fn an_empty_queue_says_nothing_is_waiting() {
        assert_eq!(
            queue_by_group(&[], "", None),
            "<div class=\"empty\"><span class=\"big\">No blocks yet.</span><span class=\"mono\">Nothing is waiting. An agent's blocks show up here.</span></div>"
        );
    }
}
