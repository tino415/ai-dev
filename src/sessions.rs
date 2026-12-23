use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::core::{Result, valid_name};
use crate::model::{DEFAULT_BLOCK_TIMEOUT_SECS, Preset, SessionDef};

pub const TYPE: &str = "type";
pub const START: &str = "start";
pub const SETUP: &str = "setup";
pub const BLOCK_SECONDS: &str = "block_seconds";
const NO_LIMIT: &str = "none";

pub struct Folder {
    pub name: String,
    pub contents: Contents,
    pub groups: usize,
    pub buttons: usize,
}

pub enum Contents {
    Session(SessionDef),
    CannotStart(String),
}

impl Folder {
    pub fn session(&self) -> Option<&SessionDef> {
        match &self.contents {
            Contents::Session(def) => Some(def),
            Contents::CannotStart(_) => None,
        }
    }
}

pub fn list(root: &Path) -> Vec<Folder> {
    folder_names(root)
        .into_iter()
        .map(|name| {
            let entries = entries(&root.join(&name));
            let contents = match read(root, &name) {
                Ok(def) => Contents::Session(def),
                Err(reason) => Contents::CannotStart(reason),
            };
            Folder {
                name,
                contents,
                groups: entries.groups.len(),
                buttons: entries.button_count(),
            }
        })
        .collect()
}

pub fn folder_names(root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

pub fn read(root: &Path, name: &str) -> std::result::Result<SessionDef, String> {
    if !valid_name(name) {
        return Err(format!(
            "sessions/{name}/ is not a session name: names use a-z, 0-9, - and _"
        ));
    }
    let folder = root.join(name);
    if !folder.is_dir() {
        return Err(format!("no folder sessions/{name}/"));
    }
    let preset = match read_file(&folder, name, TYPE)? {
        None => return Err(format!("sessions/{name}/ has no type file")),
        Some(text) => {
            let word = text.trim();
            Preset::parse(word).ok_or_else(|| {
                format!("sessions/{name}/type says “{word}”, not bash, iex, psql or mysql")
            })?
        }
    };
    let start = read_file(&folder, name, START)?.unwrap_or_default();
    let setup = read_file(&folder, name, SETUP)?.unwrap_or_default();
    let block_timeout_secs = match read_file(&folder, name, BLOCK_SECONDS)? {
        None => Some(DEFAULT_BLOCK_TIMEOUT_SECS),
        Some(text) => limit_in(text.trim()).ok_or_else(|| {
            format!(
                "sessions/{name}/{BLOCK_SECONDS} says “{}”, not a whole number above 0 or {NO_LIMIT}",
                text.trim()
            )
        })?,
    };
    Ok(SessionDef {
        name: name.to_string(),
        preset,
        start_command: start.trim_end_matches('\n').to_string(),
        setup_commands: setup_lines(&setup),
        block_timeout_secs,
    })
}

fn limit_in(word: &str) -> Option<Option<u64>> {
    match word {
        NO_LIMIT => Some(None),
        seconds => whole_seconds_above_zero(seconds).map(Some),
    }
}

pub fn whole_seconds_above_zero(text: &str) -> Option<u64> {
    text.parse().ok().filter(|seconds| *seconds > 0)
}

pub fn setup_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect()
}

pub fn create(root: &Path, def: &SessionDef) -> Result<()> {
    let folder = root.join(&def.name);
    fs::create_dir(&folder).map_err(|e| match e.kind() {
        ErrorKind::AlreadyExists => format!("session {} already exists", def.name),
        _ => format!("sessions/{}/: {e}", def.name),
    })?;
    let written = files_of(def)
        .into_iter()
        .try_for_each(|(file, text)| write_file(&folder, &def.name, file, &text))
        .and_then(|()| match def.block_timeout_secs {
            Some(DEFAULT_BLOCK_TIMEOUT_SECS) => Ok(()),
            limit => write_block_seconds(root, &def.name, limit),
        });
    if written.is_err() {
        let _ = fs::remove_dir_all(&folder);
    }
    written
}

pub fn write_changed(root: &Path, def: &SessionDef) -> Result<()> {
    let folder = root.join(&def.name);
    let on_disk = read(root, &def.name).ok();
    for (file, text) in files_of(def) {
        let unchanged = on_disk.as_ref().is_some_and(|old| match file {
            TYPE => old.preset == def.preset,
            START => old.start_command == def.start_command,
            _ => old.setup_commands == def.setup_commands,
        });
        if !unchanged {
            write_file(&folder, &def.name, file, &text)?;
        }
    }
    if on_disk.is_some_and(|old| old.block_timeout_secs == def.block_timeout_secs) {
        return Ok(());
    }
    write_block_seconds(root, &def.name, def.block_timeout_secs)
}

pub fn has_block_seconds(root: &Path, name: &str) -> bool {
    root.join(name).join(BLOCK_SECONDS).exists()
}

pub fn write_block_seconds(root: &Path, name: &str, limit: Option<u64>) -> Result<()> {
    let word = limit.map_or(NO_LIMIT.to_string(), |seconds| seconds.to_string());
    replace_file(
        &root.join(name),
        name,
        BLOCK_SECONDS,
        &with_final_newline(&word),
    )
}

pub fn remove(root: &Path, name: &str) -> Result<()> {
    let folder = folder_of(root, name).ok_or_else(|| format!("no folder sessions/{name}/"))?;
    fs::remove_dir_all(&folder).map_err(|e| format!("sessions/{name}/: {e}"))
}

pub fn folder_of(root: &Path, name: &str) -> Option<PathBuf> {
    let a_single_component = !name.is_empty() && name != "." && name != ".." && !name.contains('/');
    let folder = root.join(name);
    (a_single_component && folder.is_dir()).then_some(folder)
}

fn files_of(def: &SessionDef) -> [(&'static str, String); 3] {
    [
        (TYPE, with_final_newline(def.preset.name())),
        (START, with_final_newline(&def.start_command)),
        (SETUP, with_final_newline(&def.setup_commands.join("\n"))),
    ]
}

fn with_final_newline(text: &str) -> String {
    if text.is_empty() {
        String::new()
    } else {
        format!("{text}\n")
    }
}

fn read_file(folder: &Path, name: &str, file: &str) -> std::result::Result<Option<String>, String> {
    match fs::read_to_string(folder.join(file)) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("sessions/{name}/{file}: {e}")),
    }
}

fn write_file(folder: &Path, name: &str, file: &str, text: &str) -> Result<()> {
    fs::write(folder.join(file), text).map_err(|e| format!("sessions/{name}/{file}: {e}"))
}

fn replace_file(folder: &Path, name: &str, file: &str, text: &str) -> Result<()> {
    let whole_or_not_at_all = format!(".{file}.tmp");
    write_file(folder, name, &whole_or_not_at_all, text)?;
    fs::rename(folder.join(whole_or_not_at_all), folder.join(file))
        .map_err(|e| format!("sessions/{name}/{file}: {e}"))
}

pub struct Entries {
    pub files: Vec<PathBuf>,
    pub groups: Vec<PathBuf>,
}

impl Entries {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.groups.is_empty()
    }

    fn button_count(&self) -> usize {
        self.files.len()
            + self
                .groups
                .iter()
                .map(|group| button_files(group).len())
                .sum::<usize>()
    }
}

pub fn entries(folder: &Path) -> Entries {
    let (groups, files): (Vec<PathBuf>, Vec<PathBuf>) = visible_entries(folder)
        .into_iter()
        .partition(|p| p.is_dir());
    let files = files
        .into_iter()
        .filter(|path| !is_session_file(path))
        .collect();
    Entries { files, groups }
}

fn is_session_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        [TYPE, START, SETUP, BLOCK_SECONDS]
            .map(OsStr::new)
            .contains(&name)
    })
}

pub fn button_files(group: &Path) -> Vec<PathBuf> {
    visible_entries(group)
        .into_iter()
        .filter(|path| !path.is_dir())
        .collect()
}

pub fn visible_entries(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    paths
}
