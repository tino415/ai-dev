use crate::core::Core;
use crate::html::esc;
use crate::model::*;
use crate::notebook_view::{
    Part, attach_line, block_or_gone, block_view, composer_card, live, policy_text,
    session_heading, session_i_last_ran_in, toggle_label,
};

pub const TITLE: &str = "One-off";
pub const SUBTITLE: &str = "ai-dev · the last 100 blocks, outside any notebook";

pub async fn layout(core: &Core) -> String {
    let version = core.changes_so_far();
    let blocks: String = core
        .one_off_blocks_oldest_first()
        .iter()
        .rev()
        .map(|block| block_view(version, core, block))
        .collect();
    format!(
        "<div class=\"layout\" hx-ext=\"sse\" sse-connect=\"/one-off/events?since={version}\"><aside>{sessions}{variables}{agents}</aside>\
<main><p class=\"note\">Blue edge: an agent wrote it. Green edge: you wrote it. Nothing reaches a session before Run, \
and no output reaches an agent before \"Let agent read\", unless the session's policy says auto.</p>{kept}\
<div hidden data-stale sse-swap=\"stale\" hx-swap=\"none\"></div>\
<div hidden data-move sse-swap=\"block-moved\" hx-swap=\"none\"></div>{composer}\
<div id=\"blocks\" data-append sse-swap=\"block-added\" hx-target=\"this\" hx-swap=\"afterbegin\">{blocks}</div></main></div>",
        sessions = render(core, Part::Sessions).await,
        variables = render(core, Part::Variables).await,
        agents = render(core, Part::Agents).await,
        kept = render(core, Part::Kept).await,
        composer = render(core, Part::Composer).await,
    )
}

pub async fn render(core: &Core, part: Part) -> String {
    let version = core.changes_so_far();
    match part {
        Part::Block(id) => block_or_gone(version, core, &id),
        Part::Sessions => sessions_panel(version, core, &core.sessions().await),
        Part::Variables => variables_panel(version, core),
        Part::Agents => agents_panel(version, core),
        Part::Composer => composer(version, core),
        Part::Kept => kept_note(version, core),
        Part::Proposals => String::new(),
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

fn variables_panel(version: u64, core: &Core) -> String {
    let profile = core.one_off_profile().unwrap_or_default();
    let profiles: String = std::iter::once(String::new())
        .chain(core.variables().profiles.keys().cloned())
        .map(|name| {
            let selected = if name == profile { " selected" } else { "" };
            let label = if name.is_empty() {
                "none".to_string()
            } else {
                esc(&name)
            };
            format!(
                "<option value=\"{}\"{selected}>{label}</option>",
                esc(&name)
            )
        })
        .collect();
    let rows: String = core
        .one_off_variables()
        .iter()
        .map(|(name, variable)| {
            let value = if variable.secret {
                "<td class=\"secret\">secret: agent sees the name only</td>".to_string()
            } else {
                format!("<td>{}</td>", esc(&variable.value))
            };
            format!(
                "<tr><td>{}</td>{value}<td><span class=\"policy\">profile</span></td></tr>",
                esc(name)
            )
        })
        .collect();
    format!(
        "<div class=\"panel\" {live}><h2>Variables</h2>\
<div class=\"row\"><span class=\"policy\">profile</span><select name=\"profile\">{profiles}</select>\
<button hx-post=\"/one-off/profile\" hx-include=\"closest .row\" data-working=\"Saving…\">Set</button></div>\
<table class=\"vars\">{rows}</table></div>",
        live = live("variables", "variables", version),
    )
}

fn agents_panel(version: u64, core: &Core) -> String {
    let sessions: Vec<String> = core
        .session_defs()
        .iter()
        .map(|def| esc(&def.name))
        .collect();
    let variables: Vec<String> = core
        .one_off_variables()
        .iter()
        .map(|(name, variable)| format!("{}{}", esc(name), if variable.secret { "*" } else { "" }))
        .collect();
    format!(
        "<div class=\"panel\" {live}><h2>What the agent sees (MCP)</h2><div class=\"mcp\">\
<div>no join: any agent with the agent token</div>\
<div>propose_one_off_block(agent, session, code, name, description, why)</div>\
<div>read_one_off_block(name)</div><div>rerun_one_off_block(agent, name, why)</div>\
<div>list_sessions() → {sessions}</div><div>list_variables() → {variables}</div></div></div>",
        live = live("agents", "agents", version),
        sessions = sessions.join(", "),
        variables = variables.join(", "),
    )
}

fn composer(version: u64, core: &Core) -> String {
    let chosen = session_i_last_ran_in(&core.one_off_blocks_oldest_first());
    composer_card(version, &core.session_defs(), chosen, "/one-off/block")
}
