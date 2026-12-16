use crate::block_view::{
    Part, attach_line, block_or_gone, block_view, composer_card, live, policy_text,
    session_heading, session_i_last_ran_in, toggle_label,
};
use crate::core::Core;
use crate::html::esc;
use crate::model::*;

pub const TITLE: &str = "Blocks";
pub const SUBTITLE: &str = "ai-dev · the last 100 blocks";

pub async fn layout(core: &Core) -> String {
    let version = core.changes_so_far();
    let blocks: String = core
        .one_off_blocks_oldest_first()
        .iter()
        .rev()
        .map(|block| block_view(version, core, block))
        .collect();
    format!(
        "<div class=\"layout\" hx-ext=\"sse\" sse-connect=\"/one-off/events?since={version}\"><aside>{sessions}</aside>\
<main><p class=\"note\">Blue edge: an agent wrote it. Green edge: you wrote it. Nothing reaches a session before Run, \
and no output reaches an agent before \"Let agent read\", unless the session's policy says auto.</p>{kept}\
<div hidden data-stale sse-swap=\"stale\" hx-swap=\"none\"></div>\
<div hidden data-move sse-swap=\"block-moved\" hx-swap=\"none\"></div>{composer}\
<div id=\"blocks\" data-append sse-swap=\"block-added\" hx-target=\"this\" hx-swap=\"afterbegin\">{blocks}</div></main></div>",
        sessions = render(core, Part::Sessions).await,
        kept = render(core, Part::Kept).await,
        composer = render(core, Part::Composer).await,
    )
}

pub async fn render(core: &Core, part: Part) -> String {
    let version = core.changes_so_far();
    match part {
        Part::Block(id) => block_or_gone(version, core, &id),
        Part::Sessions => sessions_panel(version, core, &core.sessions().await),
        Part::Composer => composer(version, core),
        Part::Kept => kept_note(version, core),
    }
}

fn kept_note(version: u64, core: &Core) -> String {
    format!(
        "<p class=\"note\" {live}><b>{kept} of {ONE_OFF_KEPT} kept.</b> A new block drops the oldest one not queued or running, with its output. \
Run again moves a block to the top.</p>",
        live = live("kept", "kept", version),
        kept = core.one_off_blocks_oldest_first().len(),
    )
}

fn sessions_panel(version: u64, core: &Core, sessions: &[(SessionDef, bool)]) -> String {
    let rows: String = sessions
        .iter()
        .map(|(def, running)| session_row(core, def, *running))
        .collect();
    let rows = if rows.is_empty() {
        "<p class=\"policy\">None yet.</p>".to_string()
    } else {
        rows
    };
    format!(
        "<div class=\"panel\" {live}><h2>Sessions</h2>{rows}<div class=\"row\"><a href=\"/sessions\">+ new definition</a></div></div>",
        live = live("sessions", "sessions", version),
    )
}

fn session_row(core: &Core, def: &SessionDef, running: bool) -> String {
    let (toggle, working) = toggle_label(running);
    format!(
        "<div class=\"session\"><div>{heading}<div class=\"policy\">{policy}{stopped}</div>{attach}</div>\
<button hx-post=\"/one-off/sessions/{n}/{toggle}\" data-working=\"{working}\">{toggle}</button></div>",
        heading = session_heading(def, running),
        attach = attach_line(core, def, running),
        n = esc(&def.name),
        policy = policy_text(def),
        stopped = if running { "" } else { " · not running" },
    )
}

fn composer(version: u64, core: &Core) -> String {
    let chosen = session_i_last_ran_in(&core.one_off_blocks_oldest_first());
    composer_card(version, &core.session_defs(), chosen, "/one-off/block")
}
