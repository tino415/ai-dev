use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::{Core, Result, valid_name};
use crate::highlight::{Language, code_html};
use crate::html::esc;
use crate::model::{Block, BlockState};
use crate::sessions::{self, Contents, SETUP, START, TYPE};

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
        let path = root.join(&session);
        let entries = sessions::visible_entries(&path);
        let groups: Vec<&PathBuf> = entries.iter().filter(|p| p.is_dir()).collect();
        if let Contents::CannotStart(reason) = folder.contents {
            if !groups.is_empty() {
                buttons.push(problem(&session, "", reason));
            }
            continue;
        }
        for stray in entries.iter().filter(|p| !p.is_dir()) {
            let file = file_name(stray);
            if ![TYPE, START, SETUP].contains(&file.as_str()) {
                buttons.push(problem(
                    &session,
                    "",
                    format!("sessions/{session}/{file}: a button goes in a group folder"),
                ));
            }
        }
        for group_path in groups {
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
    let files = sessions::visible_entries(folder);
    let mut buttons = Vec::new();
    for path in &files {
        let file = file_name(path);
        if path.is_dir() {
            buttons.push(problem(
                session,
                group,
                format!("sessions/{session}/{group}/{file}/: a group holds files, not folders"),
            ));
            continue;
        }
        let name = file.split('.').next().unwrap();
        let script = fs::read_to_string(path);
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
        buttons.push(Button {
            session: session.into(),
            group: group.into(),
            name: name.into(),
            script,
            description,
            error,
        });
    }
    buttons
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

pub fn render(core: &Core) -> Result<String> {
    let mut html = String::new();
    let mut current_session = String::new();
    let mut current_group = String::new();
    for button in list(core)? {
        if current_session != button.session {
            current_session = button.session.clone();
            current_group = String::new();
            write!(html, "<h2>{}</h2>", esc(&current_session)).unwrap();
        }
        if current_group != button.group {
            current_group = button.group.clone();
            write!(html, "<h3>{}</h3>", esc(&current_group)).unwrap();
        }
        if let Some(error) = button.error {
            write!(html, "<p class=err>{}</p>", esc(&error)).unwrap();
            continue;
        }
        let Button {
            session,
            group,
            name,
            ..
        } = &button;
        let run = core.button_run(session, group, name);
        let language = core
            .session(session)
            .map(|session| Language::of(session.def.preset));
        let script_label = language
            .map(|language| format!(" <span class=\"lang\">· {}</span>", language.label()))
            .unwrap_or_default();
        let busy = run
            .as_ref()
            .is_some_and(|b| matches!(b.state, BlockState::Queued | BlockState::Running));
        let id = format!("button-{session}~{group}~{name}");
        let action = if busy {
            format!(
                r##"<span hx-get="/buttons" hx-select="[id='{id}']" hx-trigger="every 1s" hx-target="closest article" hx-swap="outerHTML">Running…</span>"##
            )
        } else {
            format!(
                r#"<form method="post" action="/buttons/{session}/{group}/{name}/run"><button class="primary" data-working="Running…">Run</button></form>"#
            )
        };
        write!(html,r#"<article class="panel" id="{id}"><div class="row"><strong>{name}</strong>{action}</div><p>{}</p><details><summary>Script{script_label}</summary><pre>{}</pre></details>{}</article>"#,esc(&button.description),code_html(language, &button.script),output(run)).unwrap();
    }
    if html.is_empty() {
        html.push_str(
            "No buttons yet. A file in sessions/&lt;session&gt;/&lt;group&gt;/ is a button of that session.",
        )
    }
    Ok(html)
}

fn output(run: Option<Block>) -> String {
    let Some(block) = run else {
        return String::new();
    };
    let output = esc(block.output.as_deref().unwrap_or_default());
    format!(
        r#"<p class="policy">Last run · {:?}</p><pre class="out">{output}</pre>"#,
        block.state
    )
}
