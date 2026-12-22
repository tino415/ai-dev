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
    let mut html = String::new();
    let mut rows = String::new();
    let mut current_session = String::new();
    let mut current_group = String::new();
    for button in list(core)? {
        if current_session != button.session {
            close_rows(&mut html, &mut rows);
            current_session = button.session.clone();
            current_group = String::new();
            write!(html, "<h2>{}</h2>", esc(&current_session)).unwrap();
        }
        if current_group != button.group {
            close_rows(&mut html, &mut rows);
            current_group = button.group.clone();
            write!(html, "<h3>{}</h3>", esc(&current_group)).unwrap();
        }
        if let Some(error) = button.error {
            close_rows(&mut html, &mut rows);
            write!(html, "<p class=err>{}</p>", esc(&error)).unwrap();
            continue;
        }
        rows.push_str(&card(core, &button, View::List, false, None));
    }
    close_rows(&mut html, &mut rows);
    if html.is_empty() {
        html.push_str(
            "No buttons yet. Put a file in sessions/&lt;session&gt;/ or in a group folder inside it.",
        )
    }
    Ok(html)
}

fn close_rows(html: &mut String, rows: &mut String) {
    if !rows.is_empty() {
        write!(html, r#"<div class="rows">{rows}</div>"#).unwrap();
        rows.clear();
    }
}

pub async fn render_page(core: &Core, session: &str, card: &str) -> String {
    format!(
        r#"<p><a href="/buttons">← Buttons</a></p>{}{card}"#,
        session_line(core, session).await
    )
}

pub async fn session_line_update(core: &Core, session: &str) -> String {
    session_line(core, session)
        .await
        .replacen("<div ", r#"<div hx-swap-oob="true" "#, 1)
}

pub fn unknown_page() -> String {
    r#"<p class="err">There is no such button.</p><p><a href="/buttons">← Buttons</a></p>"#.into()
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
                r#"<article class="r" id="{id}"><b>{name}</b><p class="err">{reason}</p></article>"#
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
    let (action, confirmation) = match run.as_ref() {
        Some(b) if matches!(b.state, BlockState::Queued | BlockState::Running) => {
            (in_progress(b, &path, view), String::new())
        }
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
    let error = error
        .or(button.error.as_deref())
        .map(|text| format!("<p class=err>{}</p>", esc(text)))
        .unwrap_or_default();
    let swap = r#"hx-target="closest article" hx-swap="outerHTML" hx-sync="closest article:drop""#;
    match view {
        View::List => format!(
            r#"<article class="r" id="{id}" {swap}><a href="{path}"><b>{name}</b></a>{action}{error}{confirmation}</article>"#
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
        View::List => format!(r#"<span class="busy"{}>{label}</span>"#, poll(run, path)),
        View::Page => label,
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
        r#"<p class="policy">Last run · {:?}</p><pre class="out last-run"{polling}>{output}</pre>{controls}"#,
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
