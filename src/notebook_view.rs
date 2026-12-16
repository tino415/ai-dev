use crate::core::Core;
use crate::html::esc;
use crate::model::*;

pub enum Part {
    Block(String),
    Sessions,
    Variables,
    Agents,
    Proposals,
    Composer,
    Kept,
}

pub async fn layout(core: &Core, notebook: &str) -> String {
    let version = core.changes_so_far();
    let blocks: String = core
        .blocks(notebook)
        .iter()
        .map(|block| block_view(version, core, block))
        .collect();
    let file_error = core
        .notebook_file_error(notebook)
        .map(|error| format!("<p class=\"why stopped\">{}</p>", esc(&error)))
        .unwrap_or_default();
    format!(
        "<div class=\"layout\" hx-ext=\"sse\" sse-connect=\"/n/{n}/events?since={version}\"><aside>{sessions}{variables}{agents}</aside>\
<main><p class=\"note\">Blue edge: an agent wrote it. Green edge: you wrote it. Nothing reaches a session before Run, \
and no output reaches an agent before \"Let agent read\", unless the session's policy says auto.</p>\
<div hidden data-stale sse-swap=\"stale\" hx-swap=\"none\"></div>{file_error}{proposals}\
<div class=\"foldall\"><button type=\"button\" data-all=\"shut\">▸ Fold all</button><button type=\"button\" data-all=\"open\">▾ Unfold all</button></div>\
<div id=\"blocks\" data-append sse-swap=\"block-added\" hx-target=\"this\" hx-swap=\"beforeend\">{blocks}</div>{composer}</main></div>",
        n = esc(notebook),
        sessions = render(core, notebook, Part::Sessions).await,
        variables = render(core, notebook, Part::Variables).await,
        agents = render(core, notebook, Part::Agents).await,
        proposals = render(core, notebook, Part::Proposals).await,
        composer = render(core, notebook, Part::Composer).await,
    )
}

pub fn subtitle(core: &Core, notebook: &str) -> String {
    format!("ai-dev · file: {}", core.notebook_file(notebook).display())
}

pub async fn render(core: &Core, notebook: &str, part: Part) -> String {
    let version = core.changes_so_far();
    match part {
        Part::Block(id) => block_or_gone(version, core, &id),
        Part::Sessions => sessions_panel(version, core, notebook, &core.sessions().await),
        Part::Variables => variables_panel(version, core, notebook),
        Part::Agents => agents_panel(version, core, notebook, &core.session_defs()),
        Part::Proposals => proposals_view(version, core, notebook),
        Part::Composer => composer(version, core, notebook, &core.session_defs()),
        Part::Kept => String::new(),
    }
}

pub fn live(id: &str, event: &str, version: u64) -> String {
    format!(
        "id=\"{id}\" data-guard data-v=\"{version}\" sse-swap=\"{event}\" hx-target=\"this\" hx-swap=\"outerHTML\""
    )
}

// sessions

fn sessions_panel(
    version: u64,
    core: &Core,
    notebook: &str,
    sessions: &[(SessionDef, bool)],
) -> String {
    let used = core
        .notebook(notebook)
        .map(|n| n.sessions)
        .unwrap_or_default();
    let rows: String = sessions
        .iter()
        .filter(|(def, _)| used.contains(&def.name))
        .map(|(def, running)| session_row(core, notebook, def, *running))
        .collect();
    let rows = if rows.is_empty() {
        "<p class=\"policy\">None yet. A block's session joins this list when the block is added.</p>".to_string()
    } else {
        rows
    };
    let saved: String = sessions
        .iter()
        .filter(|(def, _)| !used.contains(&def.name))
        .map(|(def, _)| format!("<option>{}</option>", esc(&def.name)))
        .collect();
    let use_saved = if saved.is_empty() {
        String::new()
    } else {
        format!(
            "<select name=\"session\">{saved}</select><button hx-post=\"/n/{}/sessions\" hx-include=\"closest .row\" \
data-working=\"Adding…\">+ use a saved session</button>",
            esc(notebook)
        )
    };
    format!(
        "<div class=\"panel\" {live}><h2>Sessions this notebook uses</h2>{rows}\
<div class=\"row\">{use_saved}<a href=\"/sessions\">+ new definition</a></div></div>",
        live = live("sessions", "sessions", version),
    )
}

fn session_row(core: &Core, notebook: &str, def: &SessionDef, running: bool) -> String {
    let (toggle, working) = toggle_label(running);
    format!(
        "<div class=\"session\"><div>{heading}<div class=\"policy\">{policy}{stopped}</div>{attach}</div>\
<button hx-post=\"/n/{nb}/sessions/{n}/{toggle}\" data-working=\"{working}\">{toggle}</button></div>",
        heading = session_heading(def, running),
        attach = attach_line(core, def, running),
        n = esc(&def.name),
        nb = esc(notebook),
        policy = policy_text(def),
        stopped = if running { "" } else { " · not running" },
    )
}

pub fn session_heading(def: &SessionDef, running: bool) -> String {
    format!(
        "<span class=\"dot{off}\"></span><b>{n}</b> <span class=\"kind\">preset {preset}</span>",
        off = if running { "" } else { " off" },
        n = esc(&def.name),
        preset = preset_name(def),
    )
}

pub fn attach_line(core: &Core, def: &SessionDef, running: bool) -> String {
    if !running {
        return String::new();
    }
    format!(
        "<div class=\"policy\"><code>tmux -L {socket} attach -t {n}</code> \
<a href=\"/sessions/{n}/terminal\" target=\"_blank\" rel=\"noopener\">Terminal ↗</a></div>",
        socket = esc(core.tmux_socket()),
        n = esc(&def.name)
    )
}

pub fn toggle_label(running: bool) -> (&'static str, &'static str) {
    if running {
        ("stop", "Stopping…")
    } else {
        ("start", "Starting…")
    }
}

pub fn preset_name(def: &SessionDef) -> String {
    [Preset::Bash, Preset::Iex, Preset::Psql, Preset::Mysql]
        .into_iter()
        .find(|preset| preset.marker_template() == def.marker_template)
        .map(|preset| format!("{preset:?}").to_lowercase())
        .unwrap_or_else(|| "custom".to_string())
}

pub fn policy_text(def: &SessionDef) -> String {
    let run = match def.run_policy {
        Policy::Ask => "ask to run",
        Policy::Auto => "auto run",
    };
    let read = match def.read_policy {
        Policy::Ask => "ask to read",
        Policy::Auto => "auto read",
    };
    format!("{run} · {read}")
}

// variables

fn variables_panel(version: u64, core: &Core, notebook: &str) -> String {
    let profile = core.notebook(notebook).and_then(|n| n.profile);
    let variables = core.variables();
    let profiles: String = std::iter::once(String::new())
        .chain(variables.profiles.keys().cloned())
        .map(|name| {
            let selected = if profile.as_deref().unwrap_or_default() == name {
                " selected"
            } else {
                ""
            };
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
    let overrides = variables
        .notebooks
        .get(notebook)
        .cloned()
        .unwrap_or_default();
    let rows: String = core
        .notebook_variables(notebook)
        .iter()
        .map(|(name, variable)| {
            let value = if variable.secret {
                "<td class=\"secret\">secret: agent sees the name only</td>".to_string()
            } else {
                format!("<td>{}</td>", esc(&variable.value))
            };
            let source = if overrides.contains_key(name) {
                format!(
                    "<input type=\"hidden\" name=\"name\" value=\"{n}\"><button class=\"no\" hx-post=\"/n/{nb}/var/delete\" \
hx-include=\"closest tr\" data-working=\"…\">remove</button>",
                    n = esc(name),
                    nb = esc(notebook)
                )
            } else {
                "<span class=\"policy\">profile</span>".to_string()
            };
            format!("<tr><td>{}</td>{value}<td>{source}</td></tr>", esc(name))
        })
        .collect();
    format!(
        "<div class=\"panel\" {live}><h2>Variables</h2>\
<div class=\"row\"><span class=\"policy\">profile</span><select name=\"profile\">{profiles}</select>\
<button hx-post=\"/n/{nb}/profile\" hx-include=\"closest .row\" data-working=\"Saving…\">Set</button></div>\
<table class=\"vars\">{rows}</table>\
<div class=\"row\"><input name=\"name\" placeholder=\"name\"><input name=\"value\" placeholder=\"value\">\
<label class=\"policy\"><input type=\"checkbox\" name=\"secret\" value=\"1\"> secret</label>\
<button hx-post=\"/n/{nb}/var\" hx-include=\"closest .row\" data-working=\"Saving…\">+ variable</button></div></div>",
        live = live("variables", "variables", version),
        nb = esc(notebook),
    )
}

// agents

fn agents_panel(version: u64, core: &Core, notebook: &str, sessions: &[SessionDef]) -> String {
    let joins: String = core
        .pending_joins(notebook)
        .iter()
        .map(|join| {
            format!(
                "<div class=\"agent-row\" id=\"join-{id}\"><span><b>{agent}</b> asks to join</span><span>\
<button class=\"ok\" hx-post=\"/joins/{id}/approve\" data-working=\"Admitting…\">Admit</button> \
<button class=\"no\" hx-post=\"/joins/{id}/deny\" data-working=\"Denying…\">Deny</button></span></div>",
                id = join.id,
                agent = esc(&join.agent)
            )
        })
        .collect();
    let tokens = core
        .notebook(notebook)
        .map(|n| n.tokens)
        .unwrap_or_default();
    let admitted: String = tokens
        .iter()
        .map(|token| {
            format!(
                "<div class=\"agent-row admitted\"><span><b>{agent}</b> joined</span>\
<button class=\"no\" hx-post=\"/n/{nb}/tokens/{id}/revoke\" data-working=\"Revoking…\">revoke</button></div>",
                agent = esc(&token.agent),
                nb = esc(notebook),
                id = token.id
            )
        })
        .collect();
    let nobody = if joins.is_empty() && tokens.is_empty() {
        format!(
            "<div>no agent yet; one calls join_notebook(\"{}\", its name)</div>",
            esc(notebook)
        )
    } else {
        String::new()
    };
    let session_names: Vec<String> = sessions.iter().map(|def| esc(&def.name)).collect();
    let variable_names: Vec<String> = core
        .notebook_variables(notebook)
        .iter()
        .map(|(name, variable)| format!("{}{}", esc(name), if variable.secret { "*" } else { "" }))
        .collect();
    format!(
        "<div class=\"panel\" {live}><h2>What the agent sees (MCP)</h2><div class=\"mcp\">{joins}{admitted}{nobody}\
<div>list_sessions() → {sessions}</div><div>list_variables() → {variables}</div></div></div>",
        live = live("agents", "agents", version),
        sessions = session_names.join(", "),
        variables = variable_names.join(", "),
    )
}

// proposed sessions

fn proposals_view(version: u64, core: &Core, notebook: &str) -> String {
    let blocks: String = core
        .notebook_proposals(notebook)
        .iter()
        .map(proposal_block)
        .collect();
    format!(
        "<div {}>{blocks}</div>",
        live("proposals", "proposals", version)
    )
}

fn proposal_block(proposal: &SessionProposal) -> String {
    let def = &proposal.def;
    let start = labelled("start", &def.start_command);
    let setup = labelled("setup", &def.setup_commands.join("\n"));
    format!(
        "<div class=\"block agent\" id=\"p-{id}\"><div class=\"bhead\"><span class=\"who\">{by}</span> → <b>new session</b>\
<span class=\"state s-proposed\">proposed session</span></div><div class=\"why\">Why: {why}</div>\
<div class=\"label\">name · preset</div><pre>{name} · {preset}</pre>{start}{setup}\
<div class=\"label\">policy</div><pre>{policy}</pre>\
<div class=\"actions\"><button class=\"primary\" hx-post=\"/proposals/{id}/start\" data-working=\"Starting…\">Start session</button>\
<button class=\"no\" hx-post=\"/proposals/{id}/reject\" data-working=\"Rejecting…\">Reject</button></div></div>",
        id = proposal.id,
        by = esc(&proposal.by),
        why = esc(&proposal.why),
        name = esc(&def.name),
        preset = preset_name(def),
        policy = policy_text(def),
    )
}

fn labelled(label: &str, code: &str) -> String {
    if code.trim().is_empty() {
        String::new()
    } else {
        format!(
            "<div class=\"label\">{label}</div><pre>{}</pre>",
            code_html(code)
        )
    }
}

// blocks

pub fn block_or_gone(version: u64, core: &Core, id: &str) -> String {
    match core.block(id) {
        Some(block) => block_view(version, core, &block),
        None => format!("<div {} hidden></div>", block_live(id, version)),
    }
}

fn block_live(id: &str, version: u64) -> String {
    live(&format!("b-{id}"), &format!("b-{id}"), version)
}

pub fn block_view(version: u64, core: &Core, block: &Block) -> String {
    let live = block_live(&block.id, version);
    let rejected_one_off = block.is_one_off() && block.state == BlockState::Rejected;
    if block.state.is_dropped() && !rejected_one_off {
        return format!("<div {live} hidden></div>");
    }
    let by_agent = block.proposed_by_agent();
    let reads_wait_for_a_click = reads_wait_for_a_click(core, block);
    let (badge, state) = state_badge(block);
    let name = block
        .name
        .as_ref()
        .map(|name| format!("<b class=\"bname\">{}</b>", esc(name)))
        .unwrap_or_default();
    let description = block
        .description
        .as_ref()
        .map(|description| format!("<div class=\"what\">{}</div>", esc(description)))
        .unwrap_or_default();
    let why = match (&block.rerun_ask, &block.why) {
        (Some(ask), _) => format!(
            "<div class=\"why\">Why (run again{by}): {why}</div>",
            by = if ask.by == block.author {
                String::new()
            } else {
                format!(", asked by {}", esc(&ask.by))
            },
            why = esc(&ask.why),
        ),
        (None, Some(why)) => format!("<div class=\"why\">Why: {}</div>", esc(why)),
        (None, None) => String::new(),
    };
    let agent_view = if by_agent {
        format!(
            "<div class=\"agentview\">{} → {}</div>",
            esc(&how_the_agent_reads(block)),
            esc(&what_the_agent_reads(block))
        )
    } else {
        String::new()
    };
    let fold = if block.state == BlockState::Pending {
        ""
    } else {
        "<button type=\"button\" class=\"bfold\" title=\"fold the block\" aria-expanded=\"true\"></button>"
    };
    format!(
        "<div class=\"block {side}{rejected}\" {live}><div class=\"bhead\">{fold}{name}<span class=\"who\">{who}</span> → <b>{session}</b>\
<span class=\"state {badge}\">{state}</span></div>{description}{why}{body}{output}{hold_read}{hidden_input}{agent_view}</div>",
        side = if by_agent { "agent" } else { "me" },
        rejected = if rejected_one_off { " rejected" } else { "" },
        who = if by_agent {
            esc(&block.author)
        } else {
            "me".to_string()
        },
        session = esc(&block.session),
        body = code_and_actions(block, reads_wait_for_a_click),
        output = output_view(block),
        hold_read = hold_read_button(block, reads_wait_for_a_click),
        hidden_input = hidden_input_form(block),
    )
}

fn reads_wait_for_a_click(core: &Core, block: &Block) -> bool {
    block.proposed_by_agent()
        && core
            .session(&block.session)
            .is_some_and(|def| def.read_policy == Policy::Ask)
}

fn state_badge(block: &Block) -> (&'static str, String) {
    let outcome = if block.state == BlockState::Failed {
        "failed"
    } else {
        "ran"
    };
    let done = if block.state == BlockState::Failed {
        "s-bad"
    } else {
        "s-done"
    };
    match block.state {
        BlockState::Pending if block.rerun_ask.is_some() => {
            ("s-proposed", "asks to run again".to_string())
        }
        BlockState::Pending => ("s-proposed", "proposed".to_string()),
        BlockState::Saved => ("s-draft", "from the notebook file".to_string()),
        BlockState::Rejected => ("s-draft", "rejected".to_string()),
        BlockState::Queued | BlockState::Running if block.release_when_done => (
            "s-proposed",
            format!("{} · agent reads when done", state_word(block.state)),
        ),
        BlockState::Queued | BlockState::Running => {
            ("s-proposed", state_word(block.state).to_string())
        }
        _ if !block.proposed_by_agent() => (done, outcome.to_string()),
        _ => match block.read {
            ReadDecision::Undecided => ("s-read", format!("{outcome} · waiting for read approval")),
            ReadDecision::Released => (done, format!("{outcome} · agent read")),
            ReadDecision::Hidden => (done, format!("{outcome} · kept hidden")),
        },
    }
}

fn state_word(state: BlockState) -> &'static str {
    if state == BlockState::Queued {
        "queued"
    } else {
        "running"
    }
}

fn code_and_actions(block: &Block, reads_wait_for_a_click: bool) -> String {
    if matches!(block.state, BlockState::Pending | BlockState::Saved) {
        let rows = block.code.lines().count().clamp(2, 20);
        let (run_class, note) = if block.proposed_by_agent() {
            (
                "primary",
                "<input name=\"note\" placeholder=\"note for the agent (optional)\">",
            )
        } else {
            ("ok", "")
        };
        let run_and_release = if reads_wait_for_a_click {
            format!(
                "<button class=\"ok\" hx-post=\"/b/{id}/run-and-release\" hx-include=\"closest .block\" data-working=\"Running…\">Run and let read</button>",
                id = block.id
            )
        } else {
            String::new()
        };
        return format!(
            "{last_run}<textarea name=\"code\" class=\"code\" rows=\"{rows}\" spellcheck=\"false\">{code}</textarea>\
<div class=\"actions\"><button class=\"{run_class}\" hx-post=\"/b/{id}/run\" hx-include=\"closest .block\" data-working=\"Running…\">Run</button>{run_and_release}\
<button class=\"no\" hx-post=\"/b/{id}/reject\" hx-include=\"closest .block\" data-working=\"Rejecting…\">Reject</button>{note}</div>{stopped}",
            last_run = last_run_output(block),
            code = esc(&block.code),
            id = block.id,
            stopped = session_stopped_line(block),
        );
    }
    let edited = block
        .proposed_code
        .as_ref()
        .map(|original| {
            format!(
                "<div class=\"label\">the agent proposed</div><pre>{}</pre>",
                code_html(original)
            )
        })
        .unwrap_or_default();
    let note_class = if block.state == BlockState::Rejected {
        "why reason"
    } else {
        "why"
    };
    let note = block
        .note
        .as_ref()
        .map(|note| {
            format!(
                "<div class=\"{note_class}\">Note to the agent: {}</div>",
                esc(note)
            )
        })
        .unwrap_or_default();
    let rerun = if block.state == BlockState::Rejected {
        format!(
            "<div class=\"actions\"><button class=\"no\" hx-post=\"/b/{id}/delete\" hx-confirm=\"Remove this rejected block from the one-off page?\" data-working=\"Deleting…\">Delete</button></div>",
            id = block.id,
        )
    } else if matches!(block.state, BlockState::Finished | BlockState::Failed) {
        format!(
            "<div class=\"actions\"><button hx-post=\"/b/{id}/rerun\" data-working=\"Running…\">Run again</button>\
<button class=\"no\" hx-post=\"/b/{id}/delete\" hx-confirm=\"Remove this block and its output from {page}? The session log keeps what it printed.\" data-working=\"Deleting…\">Delete</button></div>",
            id = block.id,
            page = match block.home {
                Home::Notebook(_) => "the notebook",
                Home::OneOff => "the one-off page",
                Home::Button => "Buttons",
            },
        )
    } else {
        String::new()
    };
    let script = fold_part(
        "script",
        "script",
        &block.code,
        block.state,
        &format!("<pre>{}</pre>{edited}", code_html(&block.code)),
    );
    format!("{script}{note}{rerun}")
}

fn fold_part(part: &str, label: &str, text: &str, state: BlockState, content: &str) -> String {
    let open = if starts_folded(text, state) {
        ""
    } else {
        " open"
    };
    format!(
        "<details class=\"part\" data-fold=\"{part}\"{open}><summary class=\"label\">{label} <span class=\"count\">· {lines}</span></summary>{content}</details>",
        lines = line_count(text),
    )
}

pub fn starts_folded(text: &str, state: BlockState) -> bool {
    text.lines().count() > 10 && matches!(state, BlockState::Finished | BlockState::Failed)
}

fn line_count(text: &str) -> String {
    match text.lines().count() {
        1 => "1 line".to_string(),
        lines => format!("{lines} lines"),
    }
}

fn last_run_output(block: &Block) -> String {
    let Some(last_run) = block.rerun_ask.as_ref().map(|ask| &ask.last_run) else {
        return String::new();
    };
    let Some(output) = &last_run.output else {
        return String::new();
    };
    let failed = if last_run.state == BlockState::Failed {
        " failed"
    } else {
        ""
    };
    format!(
        "<div class=\"label\">last run's output</div><pre class=\"out{failed}\">{}</pre>",
        esc(output)
    )
}

fn hold_read_button(block: &Block, reads_wait_for_a_click: bool) -> String {
    let queued_or_running = matches!(block.state, BlockState::Queued | BlockState::Running);
    if !(block.release_when_done && queued_or_running && reads_wait_for_a_click) {
        return String::new();
    }
    format!(
        "<div class=\"actions decide\"><button hx-post=\"/b/{id}/hold-read\" data-working=\"…\">Ask me before the agent reads</button></div>",
        id = block.id
    )
}

fn hidden_input_form(block: &Block) -> String {
    if block.state != BlockState::Running {
        return String::new();
    }
    format!(
        "<form class=\"actions decide\" hx-post=\"/b/{id}/input\" autocomplete=\"off\">\
<input type=\"password\" name=\"value\" placeholder=\"hidden input, such as a password\" autocomplete=\"off\" required>\
<button type=\"submit\" data-working=\"Sending…\">Send</button>\
<button class=\"no\" type=\"button\" hx-post=\"/b/{id}/interrupt\" hx-params=\"none\" data-working=\"Interrupting…\">Interrupt</button></form>",
        id = block.id
    )
}

fn session_stopped_line(block: &Block) -> String {
    if !block.session_stopped {
        return String::new();
    }
    let release = if block.release_when_done {
        "; once it runs, the agent reads the output when the block ends"
    } else {
        ""
    };
    format!(
        "<div class=\"why stopped decide\">Session {session} is not running{release}</div>\
<div class=\"actions decide\"><button class=\"primary\" hx-post=\"/b/{id}/start-and-run\" data-working=\"Starting…\">Start {session} and run</button>\
<button class=\"no\" hx-post=\"/b/{id}/cancel-start\" data-working=\"…\">Cancel</button></div>",
        session = esc(&block.session),
        id = block.id,
    )
}

fn output_view(block: &Block) -> String {
    let Some(output) = &block.output else {
        return String::new();
    };
    let undecided = block.proposed_by_agent() && block.read == ReadDecision::Undecided;
    let running = block.state == BlockState::Running;
    let label = match (running, undecided) {
        (true, _) => "output so far (only you see it)",
        (false, true) => "output (only you see it so far)",
        (false, false) => "output",
    };
    let failed = if block.state == BlockState::Failed {
        " failed"
    } else {
        ""
    };
    let actions = if running {
        String::new()
    } else if undecided {
        format!(
            "<div class=\"actions decide\"><button class=\"ok\" hx-post=\"/b/{id}/release\" data-working=\"Releasing…\">Let agent read</button>\
<button class=\"no\" hx-post=\"/b/{id}/hide\" data-working=\"Hiding…\">Keep hidden</button></div>",
            id = block.id
        )
    } else {
        String::new()
    };
    let output_part = fold_part(
        "output",
        label,
        output,
        block.state,
        &format!("<pre class=\"out{failed}\">{}</pre>", esc(output)),
    );
    format!("{output_part}{actions}")
}

fn how_the_agent_reads(block: &Block) -> String {
    match (&block.home, &block.name) {
        (Home::OneOff, Some(name)) => format!("read_one_off_block(\"{name}\")"),
        _ => "read_block".to_string(),
    }
}

fn what_the_agent_reads(block: &Block) -> String {
    match (block.state, block.read, &block.output) {
        (BlockState::Pending | BlockState::Saved, _, _) => "waiting for you to run it".to_string(),
        (BlockState::Rejected, _, _) if block.note.is_some() => {
            "rejected, with your note".to_string()
        }
        (BlockState::Rejected, _, _) => "rejected".to_string(),
        (BlockState::Queued | BlockState::Running, _, _) => {
            format!("{:?}, no output yet", block.state).to_lowercase()
        }
        (_, ReadDecision::Released, Some(_)) => "the output above".to_string(),
        (_, ReadDecision::Hidden, Some(_)) => "\"the owner kept the output hidden\"".to_string(),
        (_, _, Some(_)) => "\"finished, waiting for the owner to release the output\"".to_string(),
        (_, _, None) => "no output".to_string(),
    }
}

// composer

fn composer(version: u64, core: &Core, notebook: &str, sessions: &[SessionDef]) -> String {
    let chosen = session_i_last_ran_in(&core.blocks(notebook)).or_else(|| {
        core.notebook(notebook)
            .and_then(|n| n.sessions.first().cloned())
    });
    composer_card(
        version,
        sessions,
        chosen,
        &format!("/n/{}/block", esc(notebook)),
    )
}

pub fn composer_card(
    version: u64,
    sessions: &[SessionDef],
    chosen: Option<String>,
    action: &str,
) -> String {
    let live = live("composer", "composer", version);
    if sessions.is_empty() {
        return format!(
            "<div class=\"block me\" {live}><div class=\"bhead\"><span class=\"who\">me</span></div>\
<p class=\"why\">No sessions yet. <a href=\"/sessions\">Define one</a> to run blocks in it.</p><p></p></div>"
        );
    }
    let chosen = chosen.unwrap_or_else(|| sessions[0].name.clone());
    let options: String = sessions
        .iter()
        .map(|def| {
            let selected = if def.name == chosen { " selected" } else { "" };
            format!("<option{selected}>{}</option>", esc(&def.name))
        })
        .collect();
    format!(
        "<div class=\"block me\" {live}><div class=\"bhead\"><span class=\"who\">me</span> → <select name=\"session\">{options}</select>\
<input name=\"name\" placeholder=\"name (optional)\" autocapitalize=\"none\" spellcheck=\"false\">\
<span class=\"state s-draft\">draft</span></div>\
<input class=\"describe\" name=\"description\" placeholder=\"what it does (optional)\">\
<textarea name=\"code\" class=\"code\" rows=\"3\" spellcheck=\"false\" placeholder=\"code to run; {{{{name}}}} fills a variable\"></textarea>\
<div class=\"actions\"><button class=\"ok\" hx-post=\"{action}\" hx-include=\"closest .block\" data-working=\"Running…\">Run</button></div></div>",
    )
}

pub fn session_i_last_ran_in(blocks_oldest_first: &[Block]) -> Option<String> {
    blocks_oldest_first
        .iter()
        .rev()
        .filter(|block| !block.state.is_dropped())
        .find(|block| block.author == HUMAN)
        .map(|block| block.session.clone())
}

fn code_html(code: &str) -> String {
    let mut html = String::new();
    let mut rest = code;
    while let Some(start) = rest.find("{{") {
        let Some(length) = rest[start..].find("}}") else {
            break;
        };
        let end = start + length + 2;
        html.push_str(&esc(&rest[..start]));
        html.push_str(&format!(
            "<span class=\"var\">{}</span>",
            esc(&rest[start..end])
        ));
        rest = &rest[end..];
    }
    html.push_str(&esc(rest));
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(count: usize) -> String {
        (1..=count).map(|n| format!("line {n}\n")).collect()
    }

    fn my_block(state: BlockState, code: &str, output: Option<&str>) -> Block {
        let mut block = Block::new(Home::Notebook("nb".to_string()), "sh", code, HUMAN);
        block.state = state;
        block.output = output.map(str::to_string);
        block
    }

    #[test]
    fn only_an_ended_block_starts_folded_and_only_past_ten_lines() {
        assert!(starts_folded(&lines(11), BlockState::Finished));
        assert!(starts_folded(&lines(11), BlockState::Failed));
        assert!(!starts_folded(&lines(10), BlockState::Finished));
        assert!(!starts_folded(&lines(11), BlockState::Running));
        assert!(!starts_folded(&lines(11), BlockState::Queued));
    }

    #[test]
    fn a_finished_block_with_eleven_output_lines_renders_its_output_folded() {
        let block = my_block(BlockState::Finished, "seq 11", Some(&lines(11)));
        assert!(
            output_view(&block).starts_with(
                "<details class=\"part\" data-fold=\"output\"><summary class=\"label\">output <span class=\"count\">· 11 lines</span></summary>"
            ),
            "{}",
            output_view(&block)
        );
    }

    #[test]
    fn a_finished_block_with_ten_output_lines_renders_its_output_open() {
        let block = my_block(BlockState::Finished, "seq 10", Some(&lines(10)));
        assert!(
            output_view(&block).starts_with(
                "<details class=\"part\" data-fold=\"output\" open><summary class=\"label\">output <span class=\"count\">· 10 lines</span></summary>"
            ),
            "{}",
            output_view(&block)
        );
    }

    #[test]
    fn a_running_block_shows_its_long_output_so_far_open() {
        let block = my_block(BlockState::Running, "seq 30", Some(&lines(30)));
        assert!(
            output_view(&block).starts_with(
                "<details class=\"part\" data-fold=\"output\" open><summary class=\"label\">output so far (only you see it) <span class=\"count\">· 30 lines</span></summary>"
            ),
            "{}",
            output_view(&block)
        );
    }

    #[test]
    fn the_read_decision_stays_outside_the_folded_output() {
        let mut block = my_block(BlockState::Finished, "seq 11", Some(&lines(11)));
        block.author = "agent-a".to_string();
        let html = output_view(&block);
        let decision = html.find("Let agent read").unwrap();
        assert!(html.find("</details>").unwrap() < decision, "{html}");
        assert!(
            html.contains("<div class=\"actions decide\"><button class=\"ok\""),
            "{html}"
        );
    }

    #[test]
    fn a_script_of_one_line_folds_with_the_original_the_agent_proposed() {
        let mut block = my_block(BlockState::Finished, "ls -l", Some("total 0\n"));
        block.proposed_code = Some("ls".to_string());
        block.note = Some("long listing".to_string());
        let html = code_and_actions(&block, false);
        assert!(
            html.starts_with(
                "<details class=\"part\" data-fold=\"script\" open><summary class=\"label\">script <span class=\"count\">· 1 line</span></summary>\
<pre>ls -l</pre><div class=\"label\">the agent proposed</div><pre>ls</pre></details>\
<div class=\"why\">Note to the agent: long listing</div>"
            ),
            "{html}"
        );
    }

    #[test]
    fn a_long_script_of_a_failed_block_starts_folded() {
        let block = my_block(BlockState::Failed, &lines(12), Some("boom\n"));
        assert!(
            code_and_actions(&block, false)
                .starts_with("<details class=\"part\" data-fold=\"script\"><summary"),
            "{}",
            code_and_actions(&block, false)
        );
    }

    #[test]
    fn a_proposed_block_shows_its_script_as_a_textarea_without_folds() {
        let block = my_block(BlockState::Pending, &lines(12), None);
        let html = code_and_actions(&block, false);
        assert!(html.starts_with("<textarea"), "{html}");
        assert!(!html.contains("<details"), "{html}");
    }

    fn rendered(state: BlockState) -> String {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::open(dir.path(), "http://localhost:7471", "aidev-test-view").unwrap();
        block_view(1, &core, &my_block(state, "echo hi", None))
    }

    #[test]
    fn a_block_from_the_notebook_file_has_a_fold_button() {
        let html = rendered(BlockState::Saved);
        assert!(
            html.contains("<button type=\"button\" class=\"bfold\""),
            "{html}"
        );
    }

    #[test]
    fn a_proposed_block_has_no_fold_button() {
        let html = rendered(BlockState::Pending);
        assert!(!html.contains("class=\"bfold\""), "{html}");
    }
}
