use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

pub const HUMAN: &str = "human";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    Ask,
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    Bash,
    Iex,
    Psql,
    Mysql,
}

impl Preset {
    pub fn marker_template(self) -> &'static str {
        match self {
            Preset::Bash => "printf '%s%s\\n' '{head}' '{tail}'",
            Preset::Iex => "IO.puts(\"{head}\" <> \"{tail}\")",
            Preset::Psql => "; SELECT '{head}' || '{tail}';",
            Preset::Mysql => "SELECT CONCAT('{head}', '{tail}');",
        }
    }

    pub const ALL: [Preset; 4] = [Preset::Bash, Preset::Iex, Preset::Psql, Preset::Mysql];

    pub fn name(self) -> &'static str {
        match self {
            Preset::Bash => "bash",
            Preset::Iex => "iex",
            Preset::Psql => "psql",
            Preset::Mysql => "mysql",
        }
    }

    pub fn parse(name: &str) -> Option<Preset> {
        Preset::ALL.into_iter().find(|preset| preset.name() == name)
    }
}

pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 30 * 60;
pub const DEFAULT_BLOCK_TIMEOUT_SECS: u64 = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionDef {
    pub name: String,
    pub preset: Preset,
    pub start_command: String,
    pub setup_commands: Vec<String>,
    pub block_timeout_secs: Option<u64>,
}

impl SessionDef {
    pub fn marker_template(&self) -> &'static str {
        self.preset.marker_template()
    }

    pub fn reads_a_block_as_one_command(&self) -> bool {
        self.preset == Preset::Bash
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSettings {
    pub profile: Option<String>,
    pub run_policy: Policy,
    pub read_policy: Policy,
    pub idle_timeout_secs: u64,
    #[serde(
        default,
        rename = "block_timeout_secs",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_even_when_null"
    )]
    pub block_timeout_kept_in_the_state_file: Option<Option<u64>>,
}

fn present_even_when_null<'de, D: Deserializer<'de>>(
    value: D,
) -> std::result::Result<Option<Option<u64>>, D::Error> {
    Option::deserialize(value).map(Some)
}

impl Default for SessionSettings {
    fn default() -> Self {
        SessionSettings {
            profile: None,
            run_policy: Policy::Ask,
            read_policy: Policy::Ask,
            idle_timeout_secs: DEFAULT_IDLE_TIMEOUT_SECS,
            block_timeout_kept_in_the_state_file: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Session {
    pub def: SessionDef,
    pub settings: SessionSettings,
}

impl Session {
    pub fn from_preset(name: &str, preset: Preset, start_command: &str, setup: &[String]) -> Self {
        Session {
            def: SessionDef {
                name: name.to_string(),
                preset,
                start_command: start_command.to_string(),
                setup_commands: setup.to_vec(),
                block_timeout_secs: Some(DEFAULT_BLOCK_TIMEOUT_SECS),
            },
            settings: SessionSettings::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockState {
    #[serde(alias = "saved")]
    Pending,
    Queued,
    Running,
    Finished,
    Failed,
    Rejected,
    Deleted,
}

impl BlockState {
    pub fn is_dropped(self) -> bool {
        matches!(self, BlockState::Rejected | BlockState::Deleted)
    }

    pub fn has_ended(self) -> bool {
        matches!(self, BlockState::Finished | BlockState::Failed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReadDecision {
    Undecided,
    Released,
    Hidden,
}

pub const ONE_OFF_KEPT: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Home {
    Button,
    OneOff,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RerunAsk {
    pub by: String,
    pub why: String,
    pub last_run: LastRun,
    #[serde(default)]
    pub newer_one_offs: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LastRun {
    pub state: BlockState,
    pub output: Option<String>,
    pub read: ReadDecision,
    #[serde(default)]
    pub typed_into: bool,
    #[serde(default)]
    pub columns: Option<u16>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Block {
    pub id: String,
    pub home: Home,
    pub session: String,
    pub code: String,
    pub author: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub why: Option<String>,
    pub state: BlockState,
    pub proposed_code: Option<String>,
    pub note: Option<String>,
    pub output: Option<String>,
    pub read: ReadDecision,
    #[serde(skip)]
    pub session_stopped: bool,
    #[serde(default)]
    pub typed_into: bool,
    #[serde(default)]
    pub columns: Option<u16>,
    #[serde(skip)]
    pub release_when_done: bool,
    pub rerun_ask: Option<RerunAsk>,
    #[serde(default)]
    pub superseded: bool,
    #[serde(default)]
    pub group: Option<String>,
}

impl Block {
    pub fn is_button(&self, session: &str, group: &str, name: &str) -> bool {
        self.home == Home::Button
            && self.session == session
            && self.group.as_deref() == Some(group)
            && self.name.as_deref() == Some(name)
    }

    pub fn new(home: Home, session: &str, code: &str, author: &str) -> Self {
        Block {
            id: short_id(),
            home,
            session: session.to_string(),
            code: code.to_string(),
            author: author.to_string(),
            name: None,
            description: None,
            why: None,
            state: BlockState::Pending,
            proposed_code: None,
            note: None,
            output: None,
            read: ReadDecision::Undecided,
            session_stopped: false,
            typed_into: false,
            columns: None,
            release_when_done: false,
            rerun_ask: None,
            superseded: false,
            group: None,
        }
    }

    pub fn forget_its_run(&mut self) {
        self.output = None;
        self.read = ReadDecision::Undecided;
        self.typed_into = false;
        self.columns = None;
    }

    pub fn proposed_by_agent(&self) -> bool {
        self.author != HUMAN
    }

    pub fn is_one_off(&self) -> bool {
        self.home == Home::OneOff
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Variable {
    pub value: String,
    pub secret: bool,
}

pub type VariableSet = BTreeMap<String, Variable>;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Variables {
    pub profiles: BTreeMap<String, VariableSet>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Persisted {
    #[serde(default)]
    pub settings: BTreeMap<String, SessionSettings>,
    #[serde(default, skip_serializing)]
    pub sessions: Vec<SessionKeptInTheStateFile>,
    pub passkeys: Vec<webauthn_rs::prelude::Passkey>,
}

#[derive(Deserialize)]
pub struct SessionKeptInTheStateFile {
    pub name: String,
    #[serde(flatten)]
    pub settings: SessionSettings,
}

pub fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..10].to_string()
}

pub fn secret_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_stored_as_saved_loads_as_pending() {
        let state: BlockState = serde_json::from_str("\"saved\"").unwrap();
        assert_eq!(state, BlockState::Pending);
    }
}
