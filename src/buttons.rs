use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use crate::blocks::session_line;
use crate::core::{Core, Result, valid_name};
use crate::highlight::{Language, code_html};
use crate::html::esc;
use crate::model::{Block, BlockState};
use crate::sessions::{self, Contents};

pub struct Button {
    pub session: String,
    pub group: String,
    pub name: String,
    pub script: String,
    pub description: String,
    pub error: Option<String>,
}

pub fn list(core: &Core) -> Result<Vec<Button>> {
    let root = core.dir().join("sessions");
    let mut buttons = Vec::new();
    for folder in sessions::list(&root) {
        let session = folder.name;
        let entries = sessions::entries(&root.join(&session));
        if let Contents::CannotStart(reason) = folder.contents {
            if !entries.is_empty() {
                buttons.push(problem(&session, "", reason));
            }
            continue;
        }
        buttons.extend(file_buttons(&session, "", &entries.files));
        for group_path in &entries.groups {
            let group = file_name(group_path);
            if !valid_name(&group) {
                buttons.push(problem(
                    &session,
                    &group,
                    format!("sessions/{session}/{group}/ is not a valid group name"),
                ));
                continue;
            }
            buttons.extend(group_buttons(&session, &group, group_path));
        }
    }
    Ok(buttons)
}

fn group_buttons(session: &str, group: &str, folder: &Path) -> Vec<Button> {
    let entries = sessions::visible_entries(folder);
    let files: Vec<PathBuf> = entries.iter().filter(|p| !p.is_dir()).cloned().collect();
    let mut files = file_buttons(session, group, &files).into_iter();
    entries
        .iter()
        .filter_map(|path| {
            if path.is_dir() {
                Some(problem(
                    session,
                    group,
                    format!(
                        "sessions/{session}/{group}/{}/: a group holds files, not folders",
                        file_name(path)
                    ),
                ))
            } else {
                files.next()
            }
        })
        .collect()
}

fn file_buttons(session: &str, group: &str, files: &[PathBuf]) -> Vec<Button> {
    files
        .iter()
        .map(|path| {
            let file = file_name(path);
            let name = file.split('.').next().unwrap();
            let script = read_script(path);
            let error = if !valid_name(name) {
                Some(format!("{file} is not a valid block name"))
            } else if files.iter().any(|other| {
                other != path && other.is_file() && file_name(other).split('.').next() == Some(name)
            }) {
                Some(format!(
                    "more than one file named {name} before the first dot"
                ))
            } else {
                script.as_ref().err().map(|e| format!("{file}: {e}"))
            };
            let script = script.unwrap_or_default();
            let description = script
                .lines()
                .next()
                .and_then(|line| line.strip_prefix('#'))
                .unwrap_or_default()
                .trim()
                .to_owned();
            Button {
                session: session.into(),
                group: group.into(),
                name: name.into(),
                script,
                description,
                error,
            }
        })
        .collect()
}

pub fn path(session: &str, group: &str, name: &str) -> String {
    if group.is_empty() {
        format!("/buttons/{session}/{name}")
    } else {
        format!("/buttons/{session}/{group}/{name}")
    }
}

pub fn element_id(session: &str, group: &str, name: &str) -> String {
    if group.is_empty() {
        format!("button-{session}~{name}")
    } else {
        format!("button-{session}~{group}~{name}")
    }
}

fn read_script(path: &Path) -> std::result::Result<String, String> {
    if !path.is_file() {
        return Err("not a regular file".into());
    }
    fs::read_to_string(path).map_err(|e| e.to_string())
}

fn problem(session: &str, group: &str, error: String) -> Button {
    Button {
        session: session.into(),
        group: group.into(),
        name: String::new(),
        script: String::new(),
        description: String::new(),
        error: Some(error),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    List,
    Page,
}

impl View {
    pub fn named_in(form: &[u8]) -> View {
        if form_urlencoded::parse(form).any(|(key, value)| key == "from" && value == "page") {
            View::Page
        } else {
            View::List
        }
    }
}

pub fn render(core: &Core) -> Result<String> {
    let buttons = list(core)?;
    if buttons.is_empty() {
        return Ok(NO_BUTTONS.into());
    }
    let mut html = String::new();
    for of_session in buttons.chunk_by(|a, b| a.session == b.session) {
        write!(
            html,
            "<h2 class=\"sec name\">{}{}</h2>",
            esc(&of_session[0].session),
            button_count(of_session)
        )
        .unwrap();
        for of_group in of_session.chunk_by(|a, b| a.group == b.group) {
            let rows = rows_and_errors(core, of_group);
            match of_group[0].group.as_str() {
                "" => html.push_str(&rows),
                group => write!(
                    html,
                    r#"<div><h3 class="grp">{}</h3>{rows}</div>"#,
                    esc(group)
                )
                .unwrap(),
            }
        }
    }
    Ok(html)
}

const NO_BUTTONS: &str = "<div class=\"empty\"><span class=\"big\">No buttons yet.</span>\
<span class=\"mono\">Put a file in sessions/&lt;session&gt;/ or in a group folder inside it.</span></div>";

fn button_count(of_session: &[Button]) -> String {
    match of_session.iter().filter(|b| b.error.is_none()).count() {
        0 => String::new(),
        1 => r#" <span class="n">1 button</span>"#.into(),
        count => format!(r#" <span class="n">{count} buttons</span>"#),
    }
}

fn rows_and_errors(core: &Core, buttons: &[Button]) -> String {
    buttons
        .chunk_by(|a, b| a.error.is_none() && b.error.is_none())
        .map(|chunk| match &chunk[0].error {
            Some(error) => format!("<p class=err>{}</p>", esc(error)),
            None => {
                let rows: String = chunk
                    .iter()
                    .map(|button| card(core, button, View::List, false, None))
                    .collect();
                format!(r#"<div class="rows">{rows}</div>"#)
            }
        })
        .collect()
}

pub async fn render_page(core: &Core, session: &str, card: &str) -> String {
    format!(
        r#"<a class="back" href="/buttons">← Buttons</a>{}{card}"#,
        session_line(core, session).await
    )
}

pub async fn session_line_update(core: &Core, session: &str) -> String {
    session_line(core, session)
        .await
        .replacen("<div ", r#"<div hx-swap-oob="true" "#, 1)
}

pub fn unknown_page() -> String {
    r#"<p class="err mono">There is no such button.</p><a class="back" href="/buttons">← Buttons</a>"#.into()
}

pub const UNKNOWN_BUTTON: &str = "unknown button";

pub fn find(core: &Core, session: &str, group: &str, name: &str) -> Result<Button> {
    let button = list(core)?
        .into_iter()
        .find(|b| b.session == session && b.group == group && b.name == name)
        .ok_or(UNKNOWN_BUTTON)?;
    if let Some(error) = button.error {
        return Err(error);
    }
    Ok(button)
}

pub fn gone(session: &str, group: &str, name: &str, reason: &str, view: View) -> String {
    let id = esc(&element_id(session, group, name));
    let name = esc(name);
    let reason = esc(reason);
    match view {
        View::List => {
            format!(
                r#"<article class="r btn-row" id="{id}"><b>{name}</b><p class="err">{reason}</p></article>"#
            )
        }
        View::Page => format!(
            r#"<article class="panel" id="{id}"><strong>{name}</strong><p class="err">{reason}</p></article>"#
        ),
    }
}

pub fn card(
    core: &Core,
    button: &Button,
    view: View,
    stopped: bool,
    error: Option<&str>,
) -> String {
    let Button {
        session,
        group,
        name,
        ..
    } = button;
    let run = core.button_run(session, group, name);
    let stopped = stopped || run.as_ref().is_some_and(|b| b.session_stopped);
    let path = path(session, group, name);
    let id = element_id(session, group, name);
    let from_page = match view {
        View::List => "",
        View::Page => r#"<input type="hidden" name="from" value="page">"#,
    };
    let in_flight = run
        .as_ref()
        .filter(|b| matches!(b.state, BlockState::Queued | BlockState::Running));
    let (action, confirmation) = match in_flight {
        Some(b) => (in_progress(b, &path, view), String::new()),
        _ if button.error.is_some() => (String::new(), String::new()),
        _ if stopped => (
            String::new(),
            crate::block_view::stopped_actions(session, &path, ""),
        ),
        _ => (
            format!(
                r#"<form method="post" action="{path}/run" hx-post="{path}/run">{from_page}<button class="primary" data-working="Running…">Run</button></form>"#
            ),
            String::new(),
        ),
    };
    let running = if in_flight.is_some() { " run" } else { "" };
    let error = error
        .or(button.error.as_deref())
        .map(|text| format!("<p class=err>{}</p>", esc(text)))
        .unwrap_or_default();
    let swap = r#"hx-target="closest article" hx-swap="outerHTML" hx-sync="closest article:drop""#;
    match view {
        View::List => format!(
            r#"<article class="r btn-row{running}" id="{id}" {swap}><a href="{path}"><b>{name}</b></a>{action}{error}{confirmation}</article>"#
        ),
        View::Page => {
            let language = core.session(session).map(|s| Language::of(s.def.preset));
            let script_label = language
                .map(|language| format!(" <span class=\"lang\">· {}</span>", language.label()))
                .unwrap_or_default();
            format!(
                r#"<article class="panel" id="{id}" {swap} hx-vals='{{"from":"page"}}'><div class="row"><strong>{name}</strong>{action}</div>{error}{confirmation}<p>{}</p><details><summary>Script{script_label}</summary><pre>{}</pre></details>{}</article>"#,
                esc(&button.description),
                code_html(language, &button.script),
                output(run.as_ref(), &path)
            )
        }
    }
}

fn in_progress(run: &Block, path: &str, view: View) -> String {
    let label = format!("{:?}…", run.state);
    match view {
        View::List => format!(
            r#"<span class="busy"{}><span class="spin"></span>{label}</span>"#,
            poll(run, path)
        ),
        View::Page => format!(r#"<span class="busy"><span class="spin"></span>{label}</span>"#),
    }
}

fn poll(run: &Block, path: &str) -> String {
    let state = if run.state == BlockState::Running {
        "running"
    } else {
        "queued"
    };
    format!(
        r#" hx-get="{path}/status?id={}&amp;state={state}" hx-trigger="every 1s" hx-target="this" hx-swap="innerHTML" hx-sync="closest article:abort""#,
        run.id
    )
}

fn output(run: Option<&Block>, path: &str) -> String {
    let Some(block) = run else {
        return String::new();
    };
    if block.state == BlockState::Pending {
        return String::new();
    }
    let output = esc(block.output.as_deref().unwrap_or_default());
    let mut polling = String::new();
    let mut controls = String::new();
    if matches!(block.state, BlockState::Running | BlockState::Queued) {
        if block.state == BlockState::Running {
            controls = running_actions(block, path);
        }
        polling = poll(block, path);
    }
    format!(
        r#"<div class="label">Last run · {:?}</div><pre class="out last-run"{polling}>{output}</pre>{controls}"#,
        block.state
    )
}

fn running_actions(block: &Block, path: &str) -> String {
    format!(
        r#"<div class="actions decide">{open}<button class="no" type="button" hx-post="{path}/{id}/interrupt" data-working="Interrupting…">Interrupt</button></div>"#,
        open = crate::block_view::open_terminal_form(&block.session, &block.id, path),
        id = block.id,
    )
}
