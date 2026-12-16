use std::fmt::Write;
use std::fs;
use std::path::Path;

use crate::core::{Core, Result, valid_name};
use crate::html::esc;
use crate::model::{Block, BlockState};

pub struct Button {
    pub session: String,
    pub name: String,
    pub script: String,
    pub description: String,
    pub error: Option<String>,
}

pub fn list(core: &Core) -> Result<Vec<Button>> {
    let mut buttons = Vec::new();
    for folder in entries(&core.dir().join("buttons"))? {
        if !folder.is_dir() {
            continue;
        }
        let session = folder.file_name().unwrap().to_string_lossy();
        if core.session(&session).is_none() {
            buttons.push(Button {
                session: session.to_string(),
                name: String::new(),
                script: String::new(),
                description: String::new(),
                error: Some(format!("no session named {session}")),
            });
            continue;
        }
        let files = entries(&folder)?;
        for path in files.iter().filter(|p| p.is_file()) {
            let file = path.file_name().unwrap().to_string_lossy();
            let name = file.split('.').next().unwrap();
            let script = fs::read_to_string(path);
            let error = if !valid_name(name) {
                Some(format!("{file} is not a valid block name"))
            } else if files.iter().any(|other| {
                other != path
                    && other.is_file()
                    && other
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .split('.')
                        .next()
                        == Some(name)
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
                session: session.to_string(),
                name: name.into(),
                script,
                description,
                error,
            });
        }
    }
    Ok(buttons)
}

fn entries(dir: &Path) -> Result<Vec<std::path::PathBuf>> {
    let mut paths = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;
    paths.sort();
    Ok(paths)
}

pub fn render(core: &Core) -> Result<String> {
    let mut html = String::new();
    let mut current = String::new();
    for button in list(core)? {
        if current != button.session {
            current = button.session.clone();
            write!(html, "<h2>{}</h2>", esc(&current)).unwrap();
        }
        if let Some(error) = button.error {
            write!(html, "<p class=err>{}</p>", esc(&error)).unwrap();
            continue;
        }
        let name = button.name;
        let session = button.session;
        let run = core.button_run(&session, &name);
        let busy = run
            .as_ref()
            .is_some_and(|b| matches!(b.state, BlockState::Queued | BlockState::Running));
        let action = if busy {
            format!(
                r##"<span hx-get="/buttons" hx-select="[id='button-{session}~{name}']" hx-trigger="every 1s" hx-target="closest article" hx-swap="outerHTML">Running…</span>"##
            )
        } else {
            format!(
                r#"<form method="post" action="/buttons/{session}/{name}/run"><button class="primary" data-working="Running…">Run</button></form>"#
            )
        };
        write!(html,r#"<article class="panel" id="button-{session}~{name}"><div class="row"><strong>{name}</strong>{action}</div><p>{}</p><details><summary>Script</summary><pre>{}</pre></details>{}</article>"#,esc(&button.description),esc(&button.script),output(run)).unwrap();
    }
    if html.is_empty() {
        html.push_str(
            "No buttons yet. A file in buttons/&lt;session&gt;/ is a button of that session.",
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
