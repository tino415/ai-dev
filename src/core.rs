use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::model::*;
use crate::question::{ANOTHER_QUESTION_WAITS, Asks, PageReply, Question, Reply};
use crate::sessions::{self, Folder};
use crate::tmux::{
    AttachedClient, PaneOffItsNewestLine, TerminalSize, Tmux, strip_terminal_escapes,
};
use crate::vars;

pub type Result<T> = std::result::Result<T, String>;

const START_SETTLE: Duration = Duration::from_millis(500);
const OUTPUT_POLL: Duration = Duration::from_millis(100);
const LIVENESS_CHECK: Duration = Duration::from_secs(1);
const CHANGES_BUFFERED: usize = 256;
const SCREEN_NOT_KEPT: &str = "‹full-screen program, screen not kept›";
const CTRL_C_ECHO: &str = "^C";
const CTRL_C_ECHO_PLACEHOLDER: char = '\u{E001}';
const ALTERNATE_SCREEN_ON: &str = "\x1b[?1049h";
const ALTERNATE_SCREEN_OFF: &str = "\x1b[?1049l";
const PROMPT_SETTLE: Duration = Duration::from_millis(500);
const TERMINAL_PAGE_WAIT: Duration = Duration::from_secs(5);
const SIZE_SETTLE: Duration = Duration::from_millis(300);
const KEYS_FOLLOW_A_KEYPRESS_WITHIN: Duration = Duration::from_secs(1);
const STOPPED_WHILE_IT_RAN: &str = "ai-dev stopped while it ran";
const ONE_OFF_FILE: &str = "one-off.json";
const BUTTON_FILE: &str = "buttons.json";
const SESSIONS_DIR: &str = "sessions";
const STATE_WITH_SESSIONS: &str = "state-with-sessions.json";
pub const UNKNOWN_SESSION: &str = "unknown session";
pub const CLIPBOARD_ANSWER_WAIT: Duration = Duration::from_secs(30);
pub const LARGEST_COPY: usize = 1024 * 1024;
pub const COPY_TOO_LARGE: &str = "text over 1 MB is not copied";
const NO_ANSWER: &str = "no answer from the terminal page within 30 seconds";
const ANOTHER_READ_WAITS: &str = "another clipboard read is waiting for its answer";

pub enum PageRequest {
    Write {
        id: u64,
        text: String,
        answer: oneshot::Sender<ClipboardAnswer>,
    },
    Read {
        id: u64,
        answer: oneshot::Sender<ClipboardAnswer>,
    },
    Cancel {
        id: u64,
    },
    Ask {
        id: u64,
        question: Question,
    },
    Withdraw {
        id: u64,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum ClipboardAnswer {
    Written,
    Text(String),
    Denied,
    Dismissed,
    Replaced,
    Refused(String),
}

impl ClipboardAnswer {
    fn into_error(self) -> String {
        match self {
            ClipboardAnswer::Denied => "the clipboard read was denied".into(),
            ClipboardAnswer::Dismissed => "the copy was dismissed".into(),
            ClipboardAnswer::Replaced => {
                "a newer copy took its place before Copy was tapped".into()
            }
            ClipboardAnswer::Refused(reason) => {
                format!("the browser refused the clipboard: {reason}")
            }
            ClipboardAnswer::Written | ClipboardAnswer::Text(_) => {
                "the terminal page answered another request".into()
            }
        }
    }
}

pub struct TerminalPage {
    pub id: u64,
    pub requests: mpsc::UnboundedReceiver<PageRequest>,
}

struct OpenPage {
    session: String,
    opened: Instant,
    last_typed: Option<Instant>,
    sized_at: Option<Instant>,
    requests: mpsc::UnboundedSender<PageRequest>,
}

#[derive(Default)]
struct TerminalPages {
    open: HashMap<u64, OpenPage>,
    sessions_reading: HashSet<String>,
    questions: HashMap<String, WaitingQuestion>,
}

impl TerminalPages {
    fn tell_the_pages_of(&self, session: &str, request: impl Fn() -> PageRequest) {
        for page in self.open.values().filter(|page| page.session == session) {
            let _ = page.requests.send(request());
        }
    }
}

struct WaitingQuestion {
    id: u64,
    question: Question,
    answer: Option<oneshot::Sender<Result<Reply>>>,
}

struct AskedQuestion<'a> {
    core: &'a Core,
    session: String,
    id: u64,
}

impl Drop for AskedQuestion<'_> {
    fn drop(&mut self) {
        self.core.withdraw_question(&self.session, self.id);
    }
}

struct AskedPage {
    page: mpsc::UnboundedSender<PageRequest>,
    id: u64,
    answered: bool,
}

impl Drop for AskedPage {
    fn drop(&mut self) {
        if !self.answered {
            let _ = self.page.send(PageRequest::Cancel { id: self.id });
        }
    }
}

struct WaitingRead<'a> {
    pages: &'a Mutex<TerminalPages>,
    session: String,
}

impl Drop for WaitingRead<'_> {
    fn drop(&mut self) {
        self.pages
            .lock()
            .expect("terminal pages")
            .sessions_reading
            .remove(&self.session);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    BlockAdded { home: Home, id: String },
    Block { home: Home, id: String },
    BlockMoved { home: Home, id: String },
    Sessions,
    Variables,
}

pub struct Explanation<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub why: &'a str,
}

struct State {
    persisted: Persisted,
    vars: Variables,
    blocks: Vec<Block>,
    last_activity: HashMap<String, Instant>,
    running: HashMap<String, RunningBlock>,
    started_by_a_terminal_page: HashMap<String, Instant>,
}

struct RunningBlock {
    session: String,
    log_offset: usize,
    end_marker_command: String,
    typing: Typing,
    interrupted_at: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Typing {
    AsOneCommand,
    LineByLine,
}

#[derive(Default)]
struct ScrolledView {
    panes: HashSet<PaneOffItsNewestLine>,
}

pub struct Core {
    dir: PathBuf,
    origin: String,
    tmux: Tmux,
    state: Mutex<State>,
    session_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    scrolled_views: Mutex<HashMap<String, Arc<tokio::sync::Mutex<ScrolledView>>>>,
    one_off_file_lock: Mutex<()>,
    changes: broadcast::Sender<Change>,
    changes_sent: AtomicU64,
    terminal_pages: Mutex<TerminalPages>,
    terminal_page_sized: tokio::sync::Notify,
    page_request_ids: AtomicU64,
}

struct Marker {
    head: String,
    tail: String,
}

impl Marker {
    fn new() -> Self {
        Marker {
            head: "AIDEV_".to_string(),
            tail: secret_token()[..16].to_string(),
        }
    }

    fn full(&self) -> String {
        format!("{}{}", self.head, self.tail)
    }

    fn command(&self, template: &str) -> String {
        template
            .replace("{head}", &self.head)
            .replace("{tail}", &self.tail)
    }

    fn start(&self) -> String {
        format!("{}START_{}", self.head, self.tail)
    }

    fn block_as_one_command(&self, code: &str, typed: &str) -> String {
        let delimiter = format!("{}BLOCK_{}", self.head, self.tail);
        format!(
            "printf '%s%s\\n' '{}START_' '{}'; trap \"trap - URG; {typed}; kill -INT \\$\\$\" URG; eval \"$(cat <<'{delimiter}'\n{code}\n{delimiter}\n)\"; trap - URG; {typed}",
            self.head, self.tail
        )
    }
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

impl Core {
    pub fn open(dir: &Path, origin: &str, tmux_socket: &str) -> Result<Arc<Core>> {
        create_private_dir(&dir.join(SESSIONS_DIR))?;
        let mut persisted: Persisted = read_json(&dir.join("state.json"))?;
        if !persisted.sessions.is_empty() {
            keep_a_copy_once(&dir.join("state.json"), &dir.join(STATE_WITH_SESSIONS))?;
        }
        let settings_changed =
            settings_kept_for_the_folders(&mut persisted, &dir.join(SESSIONS_DIR));
        if settings_changed {
            write_json(&dir.join("state.json"), &persisted)?;
        }
        let vars: Variables = read_json(&dir.join("variables.json"))?;
        let one_off: Vec<Block> = read_json(&dir.join(ONE_OFF_FILE))?;
        let mut blocks = one_offs_after_a_restart(
            one_off
                .into_iter()
                .filter(Block::proposed_by_agent)
                .collect(),
        );
        let button_runs: Vec<Block> = read_json(&dir.join(BUTTON_FILE))?;
        blocks.extend(one_offs_after_a_restart(
            button_runs
                .into_iter()
                .filter(|b| b.group.is_some())
                .collect(),
        ));
        let core = Core {
            dir: dir.to_path_buf(),
            origin: origin.trim_end_matches('/').to_string(),
            tmux: Tmux::new(tmux_socket, &dir.join("runtime")),
            state: Mutex::new(State {
                persisted,
                vars,
                blocks,
                last_activity: HashMap::new(),
                running: HashMap::new(),
                started_by_a_terminal_page: HashMap::new(),
            }),
            session_locks: Mutex::new(HashMap::new()),
            scrolled_views: Mutex::new(HashMap::new()),
            one_off_file_lock: Mutex::new(()),
            changes: broadcast::channel(CHANGES_BUFFERED).0,
            changes_sent: AtomicU64::new(0),
            terminal_pages: Mutex::new(TerminalPages::default()),
            terminal_page_sized: tokio::sync::Notify::new(),
            page_request_ids: AtomicU64::new(0),
        };
        Ok(Arc::new(core))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn tmux_socket(&self) -> &str {
        self.tmux.socket()
    }

    pub fn block_link(&self, block: &Block) -> String {
        format!("{}/b/{}", self.origin, block.id)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("state lock")
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    pub fn changes_so_far(&self) -> u64 {
        self.changes_sent.load(Ordering::SeqCst)
    }

    fn notify(&self, change: Change) {
        self.changes_sent.fetch_add(1, Ordering::SeqCst);
        let _ = self.changes.send(change);
    }

    // sessions

    fn sessions_dir(&self) -> PathBuf {
        self.dir.join(SESSIONS_DIR)
    }

    pub fn session_folders(&self) -> Vec<Folder> {
        sessions::list(&self.sessions_dir())
    }

    pub fn session_defs(&self) -> Vec<SessionDef> {
        self.session_folders()
            .into_iter()
            .filter_map(|folder| folder.session().cloned())
            .collect()
    }

    pub async fn sessions(&self) -> Vec<ListedSession> {
        let folders = self.session_folders();
        let gone: Vec<String> = self
            .tmux_or_recent_session_names()
            .await
            .into_iter()
            .filter(|name| !folders.iter().any(|folder| &folder.name == name))
            .collect();
        let mut listed = Vec::new();
        for folder in folders {
            listed.push(ListedSession {
                name: folder.name.clone(),
                running: self.is_running(&folder.name).await,
                settings: self.settings_of(&folder.name),
                folder: Some(folder),
            });
        }
        for name in gone {
            if self.is_running(&name).await {
                listed.push(ListedSession {
                    settings: self.settings_of(&name),
                    name,
                    running: true,
                    folder: None,
                });
            }
        }
        listed
    }

    async fn tmux_or_recent_session_names(&self) -> BTreeSet<String> {
        let mut names: BTreeSet<String> = self.tmux.session_names().await.into_iter().collect();
        names.extend(self.state().last_activity.keys().cloned());
        names
    }

    pub fn session(&self, name: &str) -> Option<Session> {
        self.startable_session(name).ok()
    }

    pub fn startable_session(&self, name: &str) -> Result<Session> {
        let root = self.sessions_dir();
        match sessions::read(&root, name) {
            Ok(def) => Ok(Session {
                def,
                settings: self.settings_of(name),
            }),
            Err(reason) if sessions::folder_of(&root, name).is_some() => {
                Err(format!("session {name} cannot start: {reason}"))
            }
            Err(_) => Err(UNKNOWN_SESSION.into()),
        }
    }

    fn settings_of(&self, name: &str) -> SessionSettings {
        self.state()
            .persisted
            .settings
            .get(name)
            .cloned()
            .unwrap_or_default()
    }

    pub fn create_session(&self, session: Session) -> Result<()> {
        check_session_name(&session.def.name)?;
        sessions::create(&self.sessions_dir(), &session.def)?;
        self.save_settings(&session.def.name, session.settings)
    }

    pub fn save_session(&self, session: Session) -> Result<()> {
        check_session_name(&session.def.name)?;
        let root = self.sessions_dir();
        match sessions::folder_of(&root, &session.def.name) {
            Some(_) => sessions::write_changed(&root, &session.def)?,
            None => sessions::create(&root, &session.def)?,
        }
        self.save_settings(&session.def.name, session.settings)
    }

    fn save_settings(&self, name: &str, settings: SessionSettings) -> Result<()> {
        let mut state = self.state();
        let blocks_whose_buttons_follow_the_policy: Vec<(Home, String)> = state
            .blocks
            .iter()
            .filter(|b| b.session == name && b.proposed_by_agent() && !b.state.is_dropped())
            .map(|b| (b.home.clone(), b.id.clone()))
            .collect();
        state.persisted.settings.insert(name.to_string(), settings);
        self.save_state(&state)?;
        drop(state);
        self.notify(Change::Sessions);
        for (home, id) in blocks_whose_buttons_follow_the_policy {
            self.notify(Change::Block { home, id });
        }
        Ok(())
    }

    pub async fn delete_session(&self, name: &str) -> Result<()> {
        self.stop_session(name).await;
        let root = self.sessions_dir();
        if sessions::folder_of(&root, name).is_some() {
            sessions::remove(&root, name)?;
        }
        let mut state = self.state();
        state.persisted.settings.remove(name);
        state
            .blocks
            .retain(|b| !(b.home == Home::Button && b.session == name));
        self.save_state(&state)?;
        drop(state);
        self.save_runs(&Home::Button);
        self.notify(Change::Sessions);
        Ok(())
    }

    pub async fn is_running(&self, name: &str) -> bool {
        self.tmux.is_alive(name).await
    }

    pub async fn start_session(&self, name: &str) -> Result<()> {
        let session = self.startable_session(name)?;
        let lock = self.session_lock(name);
        let _guard = lock.lock().await;
        if self.is_running(name).await {
            self.touch(name);
            return Ok(());
        }
        self.tmux.start(name).await?;
        self.touch(name);
        let set = vars::effective(&self.state().vars, session.settings.profile.as_deref());
        let started = match self.run_start_sequence(&session, &set).await {
            Ok(()) => self.outlive_start(name).await,
            failed => failed,
        };
        if let Err(error) = started {
            let error = match self.tmux.dead_pane_output(name).await {
                Some(last_lines) => format!("session exited at start\n{last_lines}"),
                None => error,
            };
            self.stop_session(name).await;
            return Err(vars::mask(&error, &set));
        }
        self.notify(Change::Sessions);
        Ok(())
    }

    async fn run_start_sequence(&self, session: &Session, set: &VariableSet) -> Result<()> {
        let def = &session.def;
        if !def.start_command.trim().is_empty() {
            let command = vars::render(&def.start_command, set)?;
            self.tmux.type_lines(&def.name, &command).await?;
        }
        for setup in &def.setup_commands {
            self.run_text(None, session, Typing::LineByLine, set, setup)
                .await
                .map_err(|error| format!("setup failed: {error}"))?;
        }
        Ok(())
    }

    async fn outlive_start(&self, name: &str) -> Result<()> {
        tokio::time::sleep(START_SETTLE).await;
        if self.is_running(name).await {
            Ok(())
        } else {
            Err("session exited at start".into())
        }
    }

    pub async fn stop_session(&self, name: &str) {
        self.tmux.stop(name).await;
        self.state().last_activity.remove(name);
        self.notify(Change::Sessions);
    }

    pub async fn attach_terminal(
        &self,
        name: &str,
        size: TerminalSize,
    ) -> Result<(pty_process::Pty, AttachedClient)> {
        if !self.is_running(name).await {
            return Err(format!("session {name} is not running"));
        }
        self.touch(name);
        self.tmux.attach_client(name, size)
    }

    pub async fn detach_terminal(
        &self,
        name: &str,
        client: AttachedClient,
        pty: (pty_process::OwnedReadPty, pty_process::OwnedWritePty),
    ) {
        let size_with_the_page = self.tmux.size(name).await;
        drop(pty);
        self.tmux.detach_client(name, client).await;
        if !self.a_page_shows(name) || self.tmux.size(name).await != size_with_the_page {
            self.on_the_newest_line_of(name, async {}).await;
        }
        self.touch(name);
    }

    pub async fn scroll_terminal(&self, name: &str, lines: i64) {
        if !valid_name(name) {
            return;
        }
        let view = self.scrolled_view(name);
        let mut view = view.lock().await;
        if let Ok(Some(pane)) = self.tmux.scroll(name, lines).await {
            view.panes.insert(pane);
        }
    }

    pub async fn on_the_newest_line_of<T>(&self, name: &str, act: impl Future<Output = T>) -> T {
        let view = self.scrolled_view(name);
        let mut view = view.lock().await;
        for pane in std::mem::take(&mut view.panes) {
            if self.tmux.return_to_the_newest_line(&pane).await.is_err() {
                view.panes.insert(pane);
            }
        }
        act.await
    }

    fn scrolled_view(&self, name: &str) -> Arc<tokio::sync::Mutex<ScrolledView>> {
        self.scrolled_views
            .lock()
            .expect("scrolled views")
            .entry(name.to_string())
            .or_default()
            .clone()
    }

    pub async fn return_every_session_to_its_newest_line(&self) {
        for pane in self.tmux.panes_off_their_newest_line().await {
            let _ = self.tmux.return_to_the_newest_line(&pane).await;
        }
    }

    pub async fn restore_detached_sizes(&self) {
        for name in sessions::folder_names(&self.sessions_dir()) {
            if self.is_running(&name).await {
                self.tmux.restore_size(&name).await;
            }
        }
    }

    pub fn running_block_in(&self, session: &str) -> Option<Block> {
        self.state()
            .blocks
            .iter()
            .find(|block| block.session == session && block.state == BlockState::Running)
            .cloned()
    }

    pub async fn interrupt_the_block_running_in(&self, session: &str) -> Result<()> {
        let running = self
            .running_block_in(session)
            .ok_or("no block is running in this session")?;
        self.interrupt_block(&running.id).await
    }

    pub async fn reap_idle_sessions(&self) {
        let now = Instant::now();
        self.drop_settings_without_a_folder();
        let folders = sessions::folder_names(&self.sessions_dir());
        let mut names = self.tmux_or_recent_session_names().await;
        names.extend(folders);
        for name in names {
            let lock = self.session_lock(&name);
            let Ok(_busy_starting_or_running) = lock.try_lock() else {
                continue;
            };
            if !self.tmux.is_alive(&name).await {
                let was_running = self.state().last_activity.remove(&name).is_some();
                if was_running {
                    self.stop_session(&name).await;
                }
                continue;
            }
            let last = *self
                .state()
                .last_activity
                .entry(name.clone())
                .or_insert(now);
            let idle_timeout = Duration::from_secs(self.settings_of(&name).idle_timeout_secs);
            if self.tmux.has_attached_client(&name).await || self.a_question_waits_in(&name) {
                self.touch(&name);
            } else if now.duration_since(last) >= idle_timeout {
                self.stop_session(&name).await;
            }
        }
    }

    fn drop_settings_without_a_folder(&self) {
        let mut state = self.state();
        let folders = sessions::folder_names(&self.sessions_dir());
        let before = state.persisted.settings.len();
        state
            .persisted
            .settings
            .retain(|name, _| folders.contains(name));
        if state.persisted.settings.len() != before
            && let Err(error) = self.save_state(&state)
        {
            tracing::error!("state.json: {error}");
        }
    }

    pub fn variables(&self) -> Variables {
        self.state().vars.clone()
    }

    pub fn session_variables(&self, session: &str) -> Result<VariableSet> {
        let session = self.session(session).ok_or(UNKNOWN_SESSION)?;
        Ok(vars::effective(
            &self.state().vars,
            session.settings.profile.as_deref(),
        ))
    }
    pub fn create_profile(&self, name: &str) -> Result<()> {
        if !valid_name(name) {
            return Err("names use a-z, 0-9, - and _".into());
        }
        let mut state = self.state();
        state.vars.profiles.entry(name.to_string()).or_default();
        self.save_vars(&state)
    }

    pub fn set_variable(
        &self,
        scope: VariableScope,
        name: &str,
        value: &str,
        secret: bool,
    ) -> Result<()> {
        let mut state = self.state();
        let set = match &scope {
            VariableScope::Profile(profile) => {
                state.vars.profiles.entry(profile.clone()).or_default()
            }
        };
        set.insert(
            name.to_string(),
            Variable {
                value: value.to_string(),
                secret,
            },
        );
        self.save_vars(&state)
    }

    pub fn delete_variable(&self, scope: VariableScope, name: &str) -> Result<()> {
        let mut state = self.state();
        let set = match &scope {
            VariableScope::Profile(profile) => state.vars.profiles.get_mut(profile),
        };
        if let Some(set) = set {
            set.remove(name);
        }
        self.save_vars(&state)
    }

    // blocks

    pub fn one_off_blocks_oldest_first(&self) -> Vec<Block> {
        self.state()
            .blocks
            .iter()
            .filter(|b| b.is_one_off())
            .cloned()
            .collect()
    }

    pub fn agents_block_named(&self, name: &str) -> Option<Block> {
        let state = self.state();
        agents_one_off_named(&state, name).cloned()
    }

    pub async fn read_block(&self, name: &str, wait_seconds: u64) -> Option<Block> {
        let mut changes = self.subscribe();
        let initial = self.agents_block_named(name)?;
        if wait_seconds == 0 {
            return Some(initial);
        }
        let deadline = tokio::time::Instant::now() + read_timeout(wait_seconds);
        loop {
            {
                let state = self.state();
                let block = state.blocks.iter().find(|block| block.id == initial.id)?;
                let decided = match block.state {
                    BlockState::Rejected | BlockState::Deleted => true,
                    BlockState::Finished | BlockState::Failed => {
                        block.read != ReadDecision::Undecided
                            || read_policy_of(&state, &block.session) == Policy::Auto
                    }
                    _ => false,
                };
                if decided || tokio::time::Instant::now() >= deadline {
                    return Some(block.clone());
                }
            }
            if let Ok(Err(broadcast::error::RecvError::Closed)) =
                tokio::time::timeout_at(deadline, changes.recv()).await
            {
                return None;
            }
        }
    }

    pub fn block(&self, id: &str) -> Option<Block> {
        self.state().blocks.iter().find(|b| b.id == id).cloned()
    }

    pub fn propose_block(
        self: &Arc<Self>,
        session: &str,
        code: &str,
        agent: &str,
        explanation: &Explanation,
    ) -> Result<Block> {
        check_agent_name(agent)?;
        match self.startable_session(session) {
            Err(error) if error == UNKNOWN_SESSION => {
                return Err("unknown session; pick one from list_sessions".into());
            }
            Err(cannot_start) => return Err(cannot_start),
            Ok(_) => {}
        }
        let labels = agent_labels(explanation)?;
        self.insert_block(Home::OneOff, session, code, agent, labels)
    }

    fn insert_block(
        self: &Arc<Self>,
        home: Home,
        session: &str,
        code: &str,
        author: &str,
        labels: Labels,
    ) -> Result<Block> {
        let policy = self.startable_session(session)?.settings.run_policy;
        let mut state = self.state();
        if let Some(name) = &labels.name {
            check_block_name(name)?;
            name_free_in(&state, &home, name)?;
        }
        let mut block = Block::new(home.clone(), session, &normalize_newlines(code), author);
        block.name = labels.name;
        block.description = labels.description.map(|description| one_line(&description));
        block.why = labels.why.map(|why| one_line(&why));
        let auto = block.proposed_by_agent() && policy == Policy::Auto;
        if auto {
            block.state = BlockState::Queued;
        }
        if let (Home::OneOff, Some(name)) = (&home, &block.name) {
            supersede_rejected_one_offs_named(&mut state, name);
        }
        state.blocks.push(block.clone());
        let dropped = drop_the_oldest_one_offs_past_the_kept(&mut state, &block.id);
        drop(state);
        self.notify_block_added(&home, &block.id);
        for id in dropped {
            self.notify(Change::Block {
                home: Home::OneOff,
                id,
            });
        }
        if auto {
            self.spawn_execution(&block.id);
        }
        Ok(block)
    }

    pub fn rerun_block(self: &Arc<Self>, id: &str) -> Result<()> {
        let mut state = self.state();
        let block = block_mut(&mut state, id)?;
        if block.home == Home::Button {
            return Err("Run this file from Buttons".into());
        }
        if !matches!(block.state, BlockState::Finished | BlockState::Failed) {
            return Err("block has not finished".into());
        }
        block.state = BlockState::Pending;
        block.forget_its_run();
        let note = block.note.clone();
        let home = block.home.clone();
        if home == Home::OneOff {
            move_to_the_top(&mut state, id);
        }
        self.queue_run(state, id, None, note, false)?;
        self.notify_moved_if_one_off(&home, id);
        Ok(())
    }

    pub fn ask_to_rerun_one_off(
        self: &Arc<Self>,
        name: &str,
        agent: &str,
        why: &str,
    ) -> Result<Block> {
        check_agent_name(agent)?;
        let why = one_line(&required_why(why)?);
        let mut state = self.state();
        let block = agents_one_off_named(&state, name).ok_or_else(|| no_kept_one_off(name))?;
        let id = block.id.clone();
        let policy = run_policy_of(&state, &block.session);
        let newer_one_offs = one_offs_newer_than(&state.blocks, &id);
        let block = block_mut(&mut state, &id)?;
        match block.state {
            BlockState::Finished | BlockState::Failed => {}
            BlockState::Rejected => return Err(rejected_one_off(name, block.note.as_deref())),
            BlockState::Pending => {
                return Err("the block already waits for the owner to run it".into());
            }
            _ => return Err("the block is running; read it once it ends".into()),
        }
        block.rerun_ask = Some(RerunAsk {
            by: agent.to_string(),
            why,
            last_run: LastRun {
                state: block.state,
                output: block.output.take(),
                read: block.read,
                typed_into: block.typed_into,
                columns: block.columns,
            },
            newer_one_offs,
        });
        block.state = BlockState::Pending;
        block.forget_its_run();
        let note = block.note.clone();
        move_to_the_top(&mut state, &id);
        if policy == Policy::Auto {
            self.queue_run(state, &id, None, note, false)?;
        } else {
            drop(state);
            self.notify_block(&Home::OneOff, &id);
        }
        self.notify_moved_if_one_off(&Home::OneOff, &id);
        self.block(&id).ok_or_else(|| no_kept_one_off(name))
    }

    pub async fn start_and_run(self: &Arc<Self>, id: &str) -> Result<()> {
        let block = {
            let mut state = self.state();
            block_mut(&mut state, id)?.clone()
        };
        if block.state != BlockState::Pending {
            return Err("block is not waiting for a run".into());
        }
        self.start_session(&block.session).await?;
        self.approve(id, None, block.note, block.release_when_done)
    }

    pub fn cancel_start(&self, id: &str) -> Result<()> {
        block_mut(&mut self.state(), id)?.release_when_done = false;
        self.set_session_stopped(id, false)
    }

    fn set_session_stopped(&self, id: &str, stopped: bool) -> Result<()> {
        let mut state = self.state();
        let block = block_mut(&mut state, id)?;
        if stopped {
            block.state = BlockState::Pending;
        }
        block.session_stopped = stopped;
        let home = block.home.clone();
        drop(state);
        self.notify_block(&home, id);
        Ok(())
    }

    pub fn approve_run(
        self: &Arc<Self>,
        id: &str,
        edited_code: Option<String>,
        note: Option<String>,
    ) -> Result<()> {
        self.approve(id, edited_code, note, false)
    }

    pub fn approve_run_and_release(
        self: &Arc<Self>,
        id: &str,
        edited_code: Option<String>,
        note: Option<String>,
    ) -> Result<()> {
        self.approve(id, edited_code, note, true)
    }

    fn approve(
        self: &Arc<Self>,
        id: &str,
        edited_code: Option<String>,
        note: Option<String>,
        release_when_done: bool,
    ) -> Result<()> {
        let state = self.state();
        self.queue_run(state, id, edited_code, note, release_when_done)
    }

    fn queue_run(
        self: &Arc<Self>,
        mut state: MutexGuard<'_, State>,
        id: &str,
        edited_code: Option<String>,
        note: Option<String>,
        release_when_done: bool,
    ) -> Result<()> {
        let block = block_mut(&mut state, id)?;
        if block.state != BlockState::Pending {
            return Err("block is not waiting for a run".into());
        }
        if release_when_done && !block.proposed_by_agent() {
            return Err("only an agent's block waits for a read approval".into());
        }
        block.release_when_done = release_when_done;
        let edited_code = edited_code.map(|code| normalize_newlines(&code));
        if let Some(code) = edited_code.filter(|code| *code != block.code) {
            block.proposed_code = Some(std::mem::replace(&mut block.code, code));
        }
        block.note = note.filter(|n| !n.trim().is_empty());
        block.state = BlockState::Queued;
        block.session_stopped = false;
        let home = block.home.clone();
        drop(state);
        self.notify_block(&home, id);
        self.spawn_execution(id);
        Ok(())
    }

    pub fn reject_block(&self, id: &str, note: Option<String>) -> Result<()> {
        let mut state = self.state();
        let block = block_mut(&mut state, id)?;
        let note = note.filter(|n| !n.trim().is_empty());
        if block.is_one_off() && block.state == BlockState::Rejected {
            return match note {
                Some(note) => self.change_the_reason(state, id, note),
                None => Ok(()),
            };
        }
        if block.state != BlockState::Pending {
            return Err("block is not waiting for a run".into());
        }
        let home = block.home.clone();
        let mut moved_back = false;
        match block.rerun_ask.take() {
            Some(ask) => {
                put_the_last_run_back(block, ask.last_run);
                block.note = note.or(block.note.take());
                put_back_below(&mut state.blocks, id, &ask.newer_one_offs);
                moved_back = true;
            }
            None => {
                block.state = BlockState::Rejected;
                block.note = note;
            }
        }
        drop(state);
        self.notify_block(&home, id);
        if moved_back {
            self.notify_moved_if_one_off(&home, id);
        }
        Ok(())
    }

    fn change_the_reason(
        &self,
        mut state: MutexGuard<'_, State>,
        id: &str,
        note: String,
    ) -> Result<()> {
        block_mut(&mut state, id)?.note = Some(note);
        drop(state);
        self.notify_block(&Home::OneOff, id);
        Ok(())
    }

    pub fn delete_block(&self, id: &str) -> Result<()> {
        let mut state = self.state();
        if block_mut(&mut state, id)?.state == BlockState::Deleted {
            return Ok(());
        }
        let block = block_mut(&mut state, id)?;
        let rejected_one_off = block.is_one_off() && block.state == BlockState::Rejected;
        if !(rejected_one_off || matches!(block.state, BlockState::Finished | BlockState::Failed)) {
            return Err("only a block that has run can be deleted".into());
        }
        if block.is_one_off() {
            state.blocks.retain(|b| b.id != id);
            drop(state);
            self.notify_block(&Home::OneOff, id);
            return Ok(());
        }
        Err("only a regular block can be deleted".into())
    }

    pub fn decide_read(&self, id: &str, decision: ReadDecision) -> Result<()> {
        let mut state = self.state();
        let block = block_mut(&mut state, id)?;
        if block.output.is_none()
            || !matches!(block.state, BlockState::Finished | BlockState::Failed)
        {
            return Err("block has no output yet".into());
        }
        block.read = decision;
        let home = block.home.clone();
        drop(state);
        self.notify_block(&home, id);
        Ok(())
    }

    pub fn hold_read(&self, id: &str) -> Result<()> {
        let mut state = self.state();
        let block = block_mut(&mut state, id)?;
        if !matches!(block.state, BlockState::Queued | BlockState::Running) {
            return Err("block is not queued or running".into());
        }
        block.release_when_done = false;
        let home = block.home.clone();
        drop(state);
        self.notify_block(&home, id);
        Ok(())
    }

    fn notify_block(&self, home: &Home, id: &str) {
        self.save_runs(home);
        self.notify(Change::Block {
            home: home.clone(),
            id: id.to_string(),
        });
    }

    fn notify_block_added(&self, home: &Home, id: &str) {
        self.save_runs(home);
        self.notify(Change::BlockAdded {
            home: home.clone(),
            id: id.to_string(),
        });
    }

    fn notify_moved_if_one_off(&self, home: &Home, id: &str) {
        if *home == Home::OneOff {
            self.notify(Change::BlockMoved {
                home: Home::OneOff,
                id: id.to_string(),
            });
        }
    }

    fn save_runs(&self, home: &Home) {
        let file = match home {
            Home::OneOff => ONE_OFF_FILE,
            Home::Button => BUTTON_FILE,
        };
        let _one_writer = self.one_off_file_lock.lock().expect("run file lock");
        let kept: Vec<_> = self
            .state()
            .blocks
            .iter()
            .filter(|b| b.home == *home)
            .cloned()
            .collect();
        if let Err(error) = write_json(&self.dir.join(file), &kept) {
            tracing::error!("{file}: {error}");
        }
    }

    fn spawn_execution(self: &Arc<Self>, id: &str) {
        let core = Arc::clone(self);
        let id = id.to_string();
        tokio::spawn(async move { core.execute_block(&id).await });
    }

    async fn execute_block(&self, id: &str) {
        let Some(block) = self.block(id) else { return };
        let asked_on_a_terminal_page = self.state().started_by_a_terminal_page.remove(id);
        let session = match self.startable_session(&block.session) {
            Ok(session) => session,
            Err(error) => {
                let reason = match error.as_str() {
                    UNKNOWN_SESSION => "session was deleted".into(),
                    _ => error,
                };
                return self.finish_block(&block, Err(reason), &VariableSet::new());
            }
        };
        let def = &session.def;
        let lock = self.session_lock(&def.name);
        let _guard = lock.lock().await;
        if !self.is_running(&def.name).await {
            let _ = self.set_session_stopped(id, true);
            return;
        }
        if let Some(asked) = asked_on_a_terminal_page {
            self.wait_for_a_terminal_page_sized_since(&def.name, asked)
                .await;
        }
        let set = vars::effective(&self.state().vars, session.settings.profile.as_deref());
        let columns = self.tmux.columns(&def.name).await;
        if !self.start_running(id, columns) {
            return;
        }
        let typing = match def.reads_a_block_as_one_command() {
            true => Typing::AsOneCommand,
            false => Typing::LineByLine,
        };
        let result = self
            .run_text(Some(id), &session, typing, &set, &block.code)
            .await;
        self.state().running.remove(id);
        self.finish_block(&block, result, &set);
    }

    pub fn start_when_a_terminal_page_is_sized(&self, id: &str) {
        self.state()
            .started_by_a_terminal_page
            .insert(id.to_string(), Instant::now());
    }

    pub fn start_at_once(&self, id: &str) {
        self.state().started_by_a_terminal_page.remove(id);
    }

    async fn wait_for_a_terminal_page_sized_since(&self, session: &str, asked: Instant) {
        let deadline = tokio::time::Instant::now() + TERMINAL_PAGE_WAIT;
        loop {
            let sized = self.terminal_page_sized.notified();
            if self.a_terminal_page_has_sized_since(session, asked) {
                return tokio::time::sleep(SIZE_SETTLE).await;
            }
            if tokio::time::timeout_at(deadline, sized).await.is_err() {
                return;
            }
        }
    }

    fn a_terminal_page_has_sized_since(&self, session: &str, asked: Instant) -> bool {
        self.pages()
            .open
            .values()
            .any(|page| page.session == session && page.sized_at.is_some_and(|at| at >= asked))
    }

    pub fn terminal_page_sized_its_session(&self, page: u64) {
        if let Some(open) = self.pages().open.get_mut(&page) {
            open.sized_at = Some(Instant::now());
        }
        self.terminal_page_sized.notify_waiters();
    }

    pub fn terminal_page_sent_keys(self: &Arc<Self>, page: u64, keys: &[u8]) {
        let Some(session) = self.session_of_a_page_typed_in_just_now(page) else {
            return;
        };
        let Some((id, typing)) = self.note_typing_into_the_block_running_in(&session) else {
            return;
        };
        if typing == Typing::LineByLine && keys.contains(&b'\r') {
            let core = Arc::clone(self);
            tokio::spawn(async move { core.retype_end_marker(&id, &session).await });
        }
    }

    pub fn page_typed_just_now(&self, page: u64) -> bool {
        self.session_of_a_page_typed_in_just_now(page).is_some()
    }

    fn session_of_a_page_typed_in_just_now(&self, page: u64) -> Option<String> {
        self.pages()
            .open
            .get(&page)
            .filter(|open| {
                open.last_typed
                    .is_some_and(|at| at.elapsed() <= KEYS_FOLLOW_A_KEYPRESS_WITHIN)
            })
            .map(|open| open.session.clone())
    }

    fn note_typing_into_the_block_running_in(&self, session: &str) -> Option<(String, Typing)> {
        let mut state = self.state();
        let (id, typing) = state
            .running
            .iter()
            .find(|(_, running)| running.session == session)
            .map(|(id, running)| (id.clone(), running.typing))?;
        let block = block_mut(&mut state, &id).ok()?;
        if block.typed_into {
            return Some((id, typing));
        }
        block.typed_into = true;
        let home = block.home.clone();
        drop(state);
        self.notify_block(&home, &id);
        Some((id, typing))
    }

    fn running_typing(&self, id: &str) -> Option<Typing> {
        self.state().running.get(id).map(|running| running.typing)
    }

    pub async fn interrupt_block(&self, id: &str) -> Result<()> {
        let session = self.remember_interrupt(id)?;
        if self.running_typing(id) == Some(Typing::AsOneCommand) {
            let _ = self.tmux.send_sigurg_to_the_terminal(&session).await;
        }
        self.on_the_newest_line_of(&session, self.tmux.interrupt(&session))
            .await?;
        self.retype_end_marker(id, &session).await;
        Ok(())
    }

    fn remember_interrupt(&self, id: &str) -> Result<String> {
        let mut state = self.state();
        let running = state.running.get_mut(id).ok_or("block is not running")?;
        let at = self
            .tmux
            .log_len(&running.session)
            .saturating_sub(running.log_offset);
        running.interrupted_at.push(at);
        Ok(running.session.clone())
    }

    async fn retype_end_marker(&self, id: &str, session: &str) {
        tokio::time::sleep(PROMPT_SETTLE).await;
        let command = self
            .state()
            .running
            .get(id)
            .map(|running| running.end_marker_command.clone());
        if let Some(command) = command {
            let _ = self.tmux.type_lines(session, &command).await;
        }
    }

    fn with_interrupts_marked(
        &self,
        id: Option<&str>,
        raw: &str,
        clean: impl FnOnce(&str) -> String,
    ) -> String {
        clean(&with_interrupt_marks(raw, &self.interrupted_at(id)))
    }

    fn interrupted_at(&self, id: Option<&str>) -> Vec<usize> {
        id.and_then(|id| {
            self.state()
                .running
                .get(id)
                .map(|running| running.interrupted_at.clone())
        })
        .unwrap_or_default()
    }

    fn finish_block(&self, ran: &Block, result: Result<String>, set: &VariableSet) {
        let id = ran.id.as_str();
        let mut state = self.state();
        let read_policy = read_policy_of(&state, &ran.session);
        let Ok(block) = block_mut(&mut state, id) else {
            return;
        };
        let home = block.home.clone();
        match result {
            Ok(output) => {
                block.output = Some(output);
                block.state = BlockState::Finished;
            }
            Err(error) => {
                block.output = Some(vars::mask(&error, set));
                block.state = BlockState::Failed;
            }
        }
        let released_by_a_click = std::mem::take(&mut block.release_when_done);
        let released_by_policy = read_policy == Policy::Auto;
        let would_release =
            (released_by_policy || released_by_a_click) && block.proposed_by_agent();
        if would_release && !block.typed_into {
            block.read = ReadDecision::Released;
        }
        drop(state);
        self.notify_block(&home, id);
    }

    fn start_running(&self, id: &str, columns: Option<u16>) -> bool {
        let mut state = self.state();
        let Ok(block) = block_mut(&mut state, id) else {
            return false;
        };
        block.state = BlockState::Running;
        block.rerun_ask = None;
        block.typed_into = false;
        block.columns = columns;
        let home = block.home.clone();
        drop(state);
        self.notify_block(&home, id);
        true
    }

    async fn run_text(
        &self,
        block_id: Option<&str>,
        session: &Session,
        typing: Typing,
        set: &VariableSet,
        code: &str,
    ) -> Result<String> {
        let def = &session.def;
        if !self.is_running(&def.name).await {
            return Err(format!("session {} is not running", def.name));
        }
        let rendered = vars::render(code, set)?;
        let marker = Marker::new();
        let typed = marker.command(def.marker_template());
        let offset = self.tmux.log_len(&def.name);
        if let Some(id) = block_id {
            self.state().running.insert(
                id.to_string(),
                RunningBlock {
                    session: def.name.clone(),
                    log_offset: offset,
                    end_marker_command: typed.clone(),
                    typing,
                    interrupted_at: Vec::new(),
                },
            );
        }
        match typing {
            Typing::AsOneCommand => {
                let command = marker.block_as_one_command(&rendered, &typed);
                self.tmux.type_lines(&def.name, &command).await?;
            }
            Typing::LineByLine => {
                self.tmux.type_lines(&def.name, &rendered).await?;
                self.tmux.type_lines(&def.name, &typed).await?;
            }
        }
        self.touch(&def.name);
        let deadline = session
            .def
            .block_timeout_secs
            .and_then(|secs| Some((secs, Instant::now().checked_add(Duration::from_secs(secs))?)));
        let mut next_liveness_check = Instant::now() + LIVENESS_CHECK;
        loop {
            self.touch(&def.name);
            let text = self.tmux.log_since(&def.name, offset);
            if let Some(end) = text.find(&marker.full()) {
                self.touch(&def.name);
                let output = self.with_interrupts_marked(block_id, &text[..end], |raw| {
                    clean_output(raw, &marker, &typed, typing, Ended::AtTheMarker)
                });
                if let Some(id) = block_id {
                    self.state().running.remove(id);
                }
                return Ok(vars::mask(&output, set));
            }
            let output_so_far = || {
                self.with_interrupts_marked(block_id, &text, |raw| {
                    clean_output(raw, &marker, &typed, typing, Ended::Early)
                })
            };
            if Instant::now() >= next_liveness_check {
                if !self.is_running(&def.name).await {
                    return Err(format!("session {} exited\n{}", def.name, output_so_far()));
                }
                next_liveness_check = Instant::now() + LIVENESS_CHECK;
            }
            if let Some((secs, _)) = deadline.filter(|(_, at)| Instant::now() >= *at) {
                return Err(format!(
                    "no end marker after {secs}s, the session may still be busy\n{}",
                    output_so_far()
                ));
            }
            tokio::time::sleep(OUTPUT_POLL).await;
        }
    }

    fn touch(&self, session: &str) {
        self.state()
            .last_activity
            .insert(session.to_string(), Instant::now());
    }

    fn session_lock(&self, session: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.session_locks
            .lock()
            .expect("locks")
            .entry(session.to_string())
            .or_default()
            .clone()
    }

    pub fn passkeys(&self) -> Vec<webauthn_rs::prelude::Passkey> {
        self.state().persisted.passkeys.clone()
    }

    pub fn add_passkey(&self, passkey: webauthn_rs::prelude::Passkey) -> Result<()> {
        let mut state = self.state();
        state.persisted.passkeys.push(passkey);
        self.save_state(&state)
    }

    pub fn update_passkey_counter(
        &self,
        result: &webauthn_rs::prelude::AuthenticationResult,
    ) -> Result<()> {
        let mut state = self.state();
        for passkey in state.persisted.passkeys.iter_mut() {
            passkey.update_credential(result);
        }
        self.save_state(&state)
    }

    // persistence

    fn save_state(&self, state: &State) -> Result<()> {
        write_json(&self.dir.join("state.json"), &state.persisted)
    }

    fn save_vars(&self, state: &State) -> Result<()> {
        write_json(&self.dir.join("variables.json"), &state.vars)?;
        self.notify(Change::Variables);
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Starts {
    WhenATerminalPageIsSized,
    AtOnce,
}

pub enum VariableScope {
    Profile(String),
}

enum Ended {
    AtTheMarker,
    Early,
}

fn clean_output(raw: &str, marker: &Marker, typed: &str, typing: Typing, ended: Ended) -> String {
    let text = strip_terminal_escapes(&without_full_screen_drawings(raw));
    let all_lines: Vec<&str> = text.lines().collect();
    let lines = match typing {
        Typing::AsOneCommand => {
            let start = marker.start();
            match all_lines.iter().position(|line| line.contains(&start)) {
                Some(index) => &all_lines[index + 1..],
                None => &[][..],
            }
        }
        Typing::LineByLine => &all_lines,
    };
    let echoed_after_the_prompt = match ended {
        Ended::AtTheMarker => lines.iter().rposition(|line| line.contains(&marker.head)),
        Ended::Early => None,
    };
    lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            if Some(index) == echoed_after_the_prompt {
                return None;
            }
            without_typed_ahead_echo(line, typed)
                .and_then(without_the_echo_of_ctrl_c)
                .filter(|line| !line.contains(&marker.head))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn with_interrupt_marks(raw: &str, interrupted_at: &[usize]) -> String {
    let mut marked = raw.to_string();
    let mut latest_first = interrupted_at.to_vec();
    latest_first.sort_by_key(|at| std::cmp::Reverse(*at));
    for at in latest_first {
        if !marked.is_char_boundary(at) {
            continue;
        }
        if let Some(echo) = marked[at..].find(CTRL_C_ECHO).map(|found| at + found) {
            marked.replace_range(
                echo..echo + CTRL_C_ECHO.len(),
                &CTRL_C_ECHO_PLACEHOLDER.to_string(),
            );
        }
    }
    marked
}

fn without_the_echo_of_ctrl_c(line: Cow<'_, str>) -> Option<Cow<'_, str>> {
    if !line.contains(CTRL_C_ECHO_PLACEHOLDER) {
        return Some(line);
    }
    let output = line.replace(CTRL_C_ECHO_PLACEHOLDER, "");
    (!output.is_empty()).then_some(Cow::Owned(output))
}

fn without_full_screen_drawings(raw: &str) -> String {
    let mut kept = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find(ALTERNATE_SCREEN_ON) {
        kept.push_str(&rest[..start]);
        let drawn = &rest[start + ALTERNATE_SCREEN_ON.len()..];
        let after = match drawn.find(ALTERNATE_SCREEN_OFF) {
            Some(end) => &drawn[end + ALTERNATE_SCREEN_OFF.len()..],
            None => "",
        };
        let last_line = kept.rsplit('\n').next().unwrap_or_default();
        if !strip_terminal_escapes(last_line).is_empty() {
            kept.push('\n');
        }
        kept.push_str(SCREEN_NOT_KEPT);
        kept.push('\n');
        rest = after;
    }
    kept.push_str(rest);
    kept
}

fn without_typed_ahead_echo<'a>(line: &'a str, typed: &str) -> Option<Cow<'a, str>> {
    if !line.contains(typed) {
        return Some(Cow::Borrowed(line));
    }
    let output = line.replace(typed, "");
    (!output.is_empty()).then_some(Cow::Owned(output))
}

fn block_mut<'a>(state: &'a mut State, id: &str) -> Result<&'a mut Block> {
    state
        .blocks
        .iter_mut()
        .find(|b| b.id == id)
        .ok_or_else(|| "unknown block".to_string())
}

fn one_offs_after_a_restart(saved: Vec<Block>) -> Vec<Block> {
    let mut blocks = saved.clone();
    for block in saved {
        let Some(loaded) = blocks.iter_mut().find(|b| b.id == block.id) else {
            continue;
        };
        match (block.state, loaded.rerun_ask.take()) {
            (BlockState::Queued, Some(ask)) => {
                put_the_last_run_back(loaded, ask.last_run);
                put_back_below(&mut blocks, &block.id, &ask.newer_one_offs);
            }
            (BlockState::Queued | BlockState::Running, _) => {
                loaded.state = BlockState::Failed;
                loaded.output = Some(STOPPED_WHILE_IT_RAN.to_string());
            }
            (_, ask) => loaded.rerun_ask = ask,
        }
    }
    blocks
}

fn put_the_last_run_back(block: &mut Block, last_run: LastRun) {
    block.state = last_run.state;
    block.output = last_run.output;
    block.read = last_run.read;
    block.typed_into = last_run.typed_into;
    block.columns = last_run.columns;
    block.session_stopped = false;
    block.release_when_done = false;
}

fn agents_one_off_named<'a>(state: &'a State, name: &str) -> Option<&'a Block> {
    state.blocks.iter().rfind(|block| {
        block.is_one_off()
            && block.proposed_by_agent()
            && !block.superseded
            && block.name.as_deref() == Some(name)
    })
}

fn supersede_rejected_one_offs_named(state: &mut State, name: &str) {
    state
        .blocks
        .iter_mut()
        .filter(|block| block.is_one_off() && block.state == BlockState::Rejected)
        .filter(|block| block.name.as_deref() == Some(name))
        .for_each(|block| block.superseded = true);
}

fn no_kept_one_off(name: &str) -> String {
    format!(
        "no kept block is named {name}: the owner removed it, or it dropped as the oldest of the last {ONE_OFF_KEPT}"
    )
}

fn rejected_one_off(name: &str, note: Option<&str>) -> String {
    match note {
        Some(note) => format!("the owner rejected block {name}: {note}"),
        None => format!("the owner rejected block {name}"),
    }
}

fn move_to_the_top(state: &mut State, id: &str) {
    if let Some(at) = state.blocks.iter().position(|b| b.id == id) {
        let block = state.blocks.remove(at);
        state.blocks.push(block);
    }
}

fn one_offs_newer_than(blocks: &[Block], id: &str) -> Vec<String> {
    blocks
        .iter()
        .filter(|b| b.is_one_off())
        .skip_while(|b| b.id != id)
        .skip(1)
        .map(|b| b.id.clone())
        .collect()
}

fn put_back_below(blocks: &mut Vec<Block>, id: &str, newer_when_asked: &[String]) {
    let Some(at) = blocks.iter().position(|b| b.id == id) else {
        return;
    };
    let block = blocks.remove(at);
    let place = blocks
        .iter()
        .position(|b| newer_when_asked.contains(&b.id))
        .unwrap_or(blocks.len());
    blocks.insert(place, block);
}

fn drop_the_oldest_one_offs_past_the_kept(state: &mut State, just_added: &str) -> Vec<String> {
    let kept = state.blocks.iter().filter(|b| b.is_one_off()).count();
    let dropped: Vec<String> = state
        .blocks
        .iter()
        .filter(|b| b.is_one_off() && b.id != just_added)
        .filter(|b| !matches!(b.state, BlockState::Queued | BlockState::Running))
        .take(kept.saturating_sub(ONE_OFF_KEPT))
        .map(|b| b.id.clone())
        .collect();
    state.blocks.retain(|b| !dropped.contains(&b.id));
    dropped
}

fn name_free_in(state: &State, home: &Home, name: &str) -> Result<()> {
    let holder = state.blocks.iter().find(|block| {
        block.home == *home && !block.state.is_dropped() && block.name.as_deref() == Some(name)
    });
    match (holder, home) {
        (None, _) => Ok(()),
        (Some(_), Home::Button) => Err("duplicate button".into()),
        (Some(_), Home::OneOff) => Err(format!(
            "name {name} is taken by a kept block; pick another, or ask to rerun that one"
        )),
    }
}

fn agent_labels(explanation: &Explanation) -> Result<Labels> {
    Ok(Labels {
        name: Some(required_name(explanation.name)?.to_string()),
        description: Some(required_description(explanation.description)?),
        why: Some(required_why(explanation.why)?),
    })
}

fn check_agent_name(agent: &str) -> Result<()> {
    if !valid_name(agent) || agent == HUMAN {
        return Err("agent names use a-z, 0-9, - and _, and are not 'human'".into());
    }
    Ok(())
}

fn required_name(name: &str) -> Result<&str> {
    unless_blank(name).ok_or_else(|| {
        "name is required: a short name for the block, a-z, 0-9, - and _".to_string()
    })
}

fn check_block_name(name: &str) -> Result<()> {
    if !valid_name(name) {
        return Err("block names use a-z, 0-9, - and _, at most 40 characters".into());
    }
    Ok(())
}

fn required_description(description: &str) -> Result<String> {
    unless_blank(description)
        .map(str::to_string)
        .ok_or_else(|| "description is required: say what the code does".to_string())
}

fn required_why(why: &str) -> Result<String> {
    unless_blank(why)
        .map(str::to_string)
        .ok_or_else(|| "why is required: say what you want to learn and why".to_string())
}

fn unless_blank(text: &str) -> Option<&str> {
    Some(text.trim()).filter(|text| !text.is_empty())
}

fn normalize_newlines(code: &str) -> String {
    code.replace("\r\n", "\n")
}

fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| format!("{} is corrupt, fix or remove it: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn create_private_dir(path: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| e.to_string())
}

fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    let temp = path.with_extension("json.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temp)
        .map_err(|e| e.to_string())?;
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    std::fs::rename(&temp, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_marker_command_never_contains_the_marker_itself() {
        for preset in [Preset::Bash, Preset::Iex, Preset::Psql, Preset::Mysql] {
            let marker = Marker::new();
            let typed = marker.command(preset.marker_template());
            assert!(!typed.contains(&marker.full()), "{preset:?}");
            assert!(
                typed.contains(&marker.head) && typed.contains(&marker.tail),
                "{preset:?}"
            );
        }
    }

    #[test]
    fn output_the_typed_ahead_marker_lands_on_is_kept() {
        let marker = Marker::new();
        let typed = marker.command(Preset::Bash.marker_template());
        let raw = format!(
            "uname -s && echo checks-passed\r\n\x1b[?2004l\r{typed}Linux\r\nchecks-passed\r\n\r\n\x1b[?2004h\r\r\n\
\x1b[1;32m[\x1b]0;me@box: ~\x07me@box:~]$\x1b[0m {typed}\r\n\x1b[?2004l\r"
        );

        let output = clean_output(
            &raw,
            &marker,
            &typed,
            Typing::LineByLine,
            Ended::AtTheMarker,
        );

        assert_eq!(
            output.trim_end(),
            "uname -s && echo checks-passed\nLinux\nchecks-passed"
        );
    }

    #[test]
    fn output_the_typed_ahead_marker_lands_on_is_kept_when_the_session_exits_first() {
        let marker = Marker::new();
        let typed = marker.command(Preset::Bash.marker_template());
        let raw = format!("uname -s; exit\r\n\x1b[?2004l\r{typed}Linux\r\nexit\r\n");

        let output = clean_output(&raw, &marker, &typed, Typing::LineByLine, Ended::Early);

        assert_eq!(output.trim_end(), "uname -s; exit\nLinux\nexit");
    }

    #[test]
    fn the_terminals_echo_of_ctrl_c_after_an_interrupt_stays_out_of_the_output() {
        let marker = Marker::new();
        let typed = marker.command(Preset::Bash.marker_template());
        let raw = "intr = ^C\r\nup\r\n^Ccaught\r\nstarted\r\n^C\r\n";
        let interrupted_at = [raw.find("up").unwrap(), raw.find("started").unwrap()];

        let marked = with_interrupt_marks(raw, &interrupted_at);
        let output = clean_output(&marked, &marker, &typed, Typing::LineByLine, Ended::Early);

        assert_eq!(output, "intr = ^C\nup\ncaught\nstarted");
    }

    #[test]
    fn what_a_full_screen_program_drew_becomes_one_notice() {
        let marker = Marker::new();
        let typed = marker.command(Preset::Bash.marker_template());
        let raw = "before\r\n\x1b[?1049h\x1b[5;10H┌──┐\x1b[6;10H│ PIN │\x1b[?1049lafter\r\n";

        let output = clean_output(raw, &marker, &typed, Typing::LineByLine, Ended::AtTheMarker);

        assert_eq!(
            output,
            "before\n‹full-screen program, screen not kept›\nafter"
        );
    }

    fn core_in(dir: &tempfile::TempDir) -> Arc<Core> {
        Core::open(dir.path(), "http://localhost", "unused").unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_clipboard_read_nobody_answers_fails_after_thirty_seconds() {
        let dir = tempfile::tempdir().unwrap();
        let core = core_in(&dir);
        let mut page = core.open_terminal_page("emacs");
        let asked_at = tokio::time::Instant::now();

        let read = core.read_clipboard("emacs").await;

        assert_eq!(
            read,
            Err("no answer from the terminal page within 30 seconds".into())
        );
        assert_eq!(asked_at.elapsed(), Duration::from_secs(30));
        let Ok(PageRequest::Read { id: asked, .. }) = page.requests.try_recv() else {
            panic!("the page was not asked to read");
        };
        let Ok(PageRequest::Cancel { id: cancelled }) = page.requests.try_recv() else {
            panic!("the page was not told to stop asking");
        };
        assert_eq!(asked, cancelled);
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_read_while_one_waits_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let core = core_in(&dir);
        let mut page = core.open_terminal_page("emacs");
        let first = tokio::spawn({
            let core = Arc::clone(&core);
            async move { core.read_clipboard("emacs").await }
        });
        let Some(PageRequest::Read { answer, .. }) = page.requests.recv().await else {
            panic!("the page was not asked to read");
        };

        let second = core.read_clipboard("emacs").await;

        assert_eq!(
            second,
            Err("another clipboard read is waiting for its answer".into())
        );
        answer.send(ClipboardAnswer::Text("first".into())).unwrap();
        assert_eq!(first.await.unwrap(), Ok("first".into()));
    }

    #[tokio::test]
    async fn a_read_its_caller_gives_up_stops_the_page_asking_and_lets_the_next_read_in() {
        let dir = tempfile::tempdir().unwrap();
        let core = core_in(&dir);
        let mut page = core.open_terminal_page("emacs");
        let given_up = tokio::spawn({
            let core = Arc::clone(&core);
            async move { core.read_clipboard("emacs").await }
        });
        let Some(PageRequest::Read { id: asked, .. }) = page.requests.recv().await else {
            panic!("the page was not asked to read");
        };

        given_up.abort();
        let _ = given_up.await;

        let Some(PageRequest::Cancel { id: cancelled }) = page.requests.recv().await else {
            panic!("the page was not told to stop asking");
        };
        assert_eq!(asked, cancelled);
        let next = tokio::spawn({
            let core = Arc::clone(&core);
            async move { core.read_clipboard("emacs").await }
        });
        let Some(PageRequest::Read { answer, .. }) = page.requests.recv().await else {
            panic!("the next read was refused");
        };
        answer.send(ClipboardAnswer::Text("next".into())).unwrap();
        assert_eq!(next.await.unwrap(), Ok("next".into()));
    }

    #[tokio::test]
    async fn a_page_opened_after_one_typed_in_does_not_take_the_clipboard() {
        let dir = tempfile::tempdir().unwrap();
        let core = core_in(&dir);
        let mut typed_in = core.open_terminal_page("emacs");
        core.terminal_page_typed(typed_in.id);
        let mut opened_later = core.open_terminal_page("emacs");

        let copy = tokio::spawn({
            let core = Arc::clone(&core);
            async move { core.write_clipboard("emacs", "text".into()).await }
        });

        let Some(PageRequest::Write { answer, .. }) = typed_in.requests.recv().await else {
            panic!("the page typed in was not asked to write");
        };
        answer.send(ClipboardAnswer::Written).unwrap();
        assert_eq!(copy.await.unwrap(), Ok(()));
        assert!(opened_later.requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_copy_over_one_megabyte_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let core = core_in(&dir);
        let mut page = core.open_terminal_page("emacs");

        let copy = core
            .write_clipboard("emacs", "x".repeat(1024 * 1024 + 1))
            .await;

        assert_eq!(copy, Err("text over 1 MB is not copied".into()));
        assert!(page.requests.try_recv().is_err());
    }

    fn core_with_a_session(dir: &tempfile::TempDir) -> Arc<Core> {
        let core = core_in(dir);
        core.save_session(Session::from_preset("sh", Preset::Bash, "bash --norc", &[]))
            .unwrap();
        core
    }

    fn deploy() -> Question {
        Question::yes_or_no("Deploy 1.4.0 to production?", false).unwrap()
    }

    async fn asked_on(page: &mut TerminalPage) -> (u64, Question) {
        match page.requests.recv().await {
            Some(PageRequest::Ask { id, question }) => (id, question),
            _ => panic!("the page was not asked"),
        }
    }

    #[tokio::test]
    async fn a_second_question_while_one_waits_is_refused_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let core = core_with_a_session(&dir);
        let mut page = core.open_terminal_page("sh");
        let first = tokio::spawn({
            let core = Arc::clone(&core);
            async move { core.ask("sh", deploy()).await }
        });
        let (id, _) = asked_on(&mut page).await;

        let second = core.ask("sh", deploy()).await;

        assert_eq!(
            second,
            Err("another question is waiting for its answer".into())
        );
        core.answer_question("sh", id, PageReply::Yes);
        assert_eq!(first.await.unwrap(), Ok(Reply::Yes));
    }

    #[tokio::test]
    async fn a_question_asked_with_no_page_open_goes_to_the_next_page_that_opens() {
        let dir = tempfile::tempdir().unwrap();
        let core = core_with_a_session(&dir);
        let asked = tokio::spawn({
            let core = Arc::clone(&core);
            async move { core.ask("sh", deploy()).await }
        });
        while !core.a_question_waits_in("sh") {
            tokio::task::yield_now().await;
        }

        let mut page = core.open_terminal_page("sh");
        let (id, question) = asked_on(&mut page).await;
        core.answer_question("sh", id, PageReply::No);

        assert_eq!(question, deploy());
        assert_eq!(asked.await.unwrap(), Ok(Reply::No));
        assert!(matches!(
            page.requests.recv().await,
            Some(PageRequest::Withdraw { id: withdrawn }) if withdrawn == id
        ));
        assert!(!core.a_question_waits_in("sh"));
    }

    #[tokio::test]
    async fn a_question_whose_command_went_away_leaves_every_page_and_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let core = core_with_a_session(&dir);
        let mut pages = [core.open_terminal_page("sh"), core.open_terminal_page("sh")];
        let asked = tokio::spawn({
            let core = Arc::clone(&core);
            async move { core.ask("sh", deploy()).await }
        });
        let (id, _) = asked_on(&mut pages[0]).await;
        asked_on(&mut pages[1]).await;

        asked.abort();
        let _ = asked.await;

        for page in &mut pages {
            assert!(matches!(
                page.requests.recv().await,
                Some(PageRequest::Withdraw { id: withdrawn }) if withdrawn == id
            ));
        }
        assert!(!core.a_question_waits_in("sh"));
    }

    #[tokio::test]
    async fn an_answer_that_does_not_fit_the_question_leaves_it_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let core = core_with_a_session(&dir);
        let mut page = core.open_terminal_page("sh");
        let question = Question::yes_or_no("Drop the staging database?", true).unwrap();
        let asked = tokio::spawn({
            let core = Arc::clone(&core);
            async move { core.ask("sh", question).await }
        });
        let (id, _) = asked_on(&mut page).await;

        core.answer_question("sh", id, PageReply::Yes);
        core.answer_question("other", id, PageReply::No);
        core.answer_question("sh", id + 1, PageReply::No);
        tokio::task::yield_now().await;
        assert!(!asked.is_finished());

        core.answer_yes_after_the_passkey_check("sh", id);
        assert_eq!(asked.await.unwrap(), Ok(Reply::Yes));
    }

    #[tokio::test]
    async fn a_question_in_an_unknown_session_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let core = core_in(&dir);

        assert_eq!(
            core.ask("nowhere", deploy()).await,
            Err("unknown session".into())
        );
    }
}

impl Core {
    pub async fn write_clipboard(&self, session: &str, text: String) -> Result<()> {
        if text.len() > LARGEST_COPY {
            return Err(COPY_TOO_LARGE.into());
        }
        let answer = self
            .ask_the_page_typed_in_last(session, |id, answer| PageRequest::Write {
                id,
                text,
                answer,
            })
            .await?;
        match answer {
            ClipboardAnswer::Written => Ok(()),
            other => Err(other.into_error()),
        }
    }

    pub async fn read_clipboard(&self, session: &str) -> Result<String> {
        let _waiting = self.the_only_read_waiting_in(session)?;
        let answer = self
            .ask_the_page_typed_in_last(session, |id, answer| PageRequest::Read { id, answer })
            .await?;
        match answer {
            ClipboardAnswer::Text(text) => Ok(text),
            other => Err(other.into_error()),
        }
    }

    pub fn open_terminal_page(&self, session: &str) -> TerminalPage {
        let id = self.page_request_ids.fetch_add(1, Ordering::SeqCst);
        let (sender, requests) = mpsc::unbounded_channel();
        let mut pages = self.pages();
        if let Some(waiting) = pages.questions.get(session) {
            let _ = sender.send(PageRequest::Ask {
                id: waiting.id,
                question: waiting.question.clone(),
            });
        }
        pages.open.insert(
            id,
            OpenPage {
                session: session.to_string(),
                opened: Instant::now(),
                last_typed: None,
                sized_at: None,
                requests: sender,
            },
        );
        TerminalPage { id, requests }
    }

    pub fn terminal_page_typed(&self, page: u64) {
        if let Some(open) = self.pages().open.get_mut(&page) {
            open.last_typed = Some(Instant::now());
        }
    }

    pub fn close_terminal_page(&self, page: u64) {
        self.pages().open.remove(&page);
    }

    async fn ask_the_page_typed_in_last(
        &self,
        session: &str,
        request: impl FnOnce(u64, oneshot::Sender<ClipboardAnswer>) -> PageRequest,
    ) -> Result<ClipboardAnswer> {
        let no_page = || format!("no terminal page is open on session {session}");
        let page = self.page_typed_in_last(session).ok_or_else(no_page)?;
        let id = self.page_request_ids.fetch_add(1, Ordering::SeqCst);
        let (answer, answered) = oneshot::channel();
        page.send(request(id, answer)).map_err(|_| no_page())?;
        let mut asked = AskedPage {
            page,
            id,
            answered: false,
        };
        match tokio::time::timeout(CLIPBOARD_ANSWER_WAIT, answered).await {
            Ok(Ok(answer)) => {
                asked.answered = true;
                Ok(answer)
            }
            Ok(Err(_)) => Err("the terminal page closed before it answered".into()),
            Err(_) => Err(NO_ANSWER.into()),
        }
    }

    pub fn a_terminal_page_is_open_on(&self, session: &str) -> Result<bool> {
        if self.session(session).is_none() {
            return Err(UNKNOWN_SESSION.into());
        }
        Ok(self.a_page_shows(session))
    }

    fn a_page_shows(&self, session: &str) -> bool {
        self.pages()
            .open
            .values()
            .any(|page| page.session == session)
    }

    fn page_typed_in_last(&self, session: &str) -> Option<mpsc::UnboundedSender<PageRequest>> {
        self.pages()
            .open
            .values()
            .filter(|page| page.session == session)
            .max_by_key(|page| (page.last_typed, page.opened))
            .map(|page| page.requests.clone())
    }

    fn the_only_read_waiting_in(&self, session: &str) -> Result<WaitingRead<'_>> {
        if !self.pages().sessions_reading.insert(session.to_string()) {
            return Err(ANOTHER_READ_WAITS.into());
        }
        Ok(WaitingRead {
            pages: &self.terminal_pages,
            session: session.to_string(),
        })
    }

    fn pages(&self) -> MutexGuard<'_, TerminalPages> {
        self.terminal_pages.lock().expect("terminal pages")
    }
}

impl Core {
    pub async fn ask(&self, session: &str, question: Question) -> Result<Reply> {
        if self.session(session).is_none() {
            return Err(UNKNOWN_SESSION.into());
        }
        let (asked, answered) = self.wait_for_an_answer_in(session, question)?;
        let reply = answered
            .await
            .unwrap_or_else(|_| Err("ai-dev took the question away".into()));
        drop(asked);
        reply
    }

    pub fn answer_question(&self, session: &str, id: u64, reply: PageReply) {
        if matches!(reply, PageReply::Passphrase(_)) && self.a_passphrase_is_asked(session, id) {
            self.note_typing_into_the_block_running_in(session);
        }
        self.settle_question(session, id, |question| question.settled_by(reply));
    }

    pub fn answer_yes_after_the_passkey_check(&self, session: &str, id: u64) {
        self.settle_question(session, id, Question::settled_by_a_passed_passkey_check);
    }

    pub fn question_waits_for_the_passkey(&self, session: &str, id: u64) -> bool {
        self.pages()
            .questions
            .get(session)
            .is_some_and(|waiting| waiting.id == id && waiting.question.needs_the_passkey())
    }

    fn a_passphrase_is_asked(&self, session: &str, id: u64) -> bool {
        self.pages().questions.get(session).is_some_and(|waiting| {
            waiting.id == id && matches!(waiting.question.asks, Asks::Passphrase { .. })
        })
    }

    pub fn a_question_waits_in(&self, session: &str) -> bool {
        self.pages().questions.contains_key(session)
    }

    fn wait_for_an_answer_in(
        &self,
        session: &str,
        question: Question,
    ) -> Result<(AskedQuestion<'_>, oneshot::Receiver<Result<Reply>>)> {
        let id = self.page_request_ids.fetch_add(1, Ordering::SeqCst);
        let (answer, answered) = oneshot::channel();
        {
            let mut pages = self.pages();
            if pages.questions.contains_key(session) {
                return Err(ANOTHER_QUESTION_WAITS.into());
            }
            pages.tell_the_pages_of(session, || PageRequest::Ask {
                id,
                question: question.clone(),
            });
            pages.questions.insert(
                session.to_string(),
                WaitingQuestion {
                    id,
                    question,
                    answer: Some(answer),
                },
            );
        }
        self.notify_the_block_running_in(session);
        let asked = AskedQuestion {
            core: self,
            session: session.to_string(),
            id,
        };
        Ok((asked, answered))
    }

    fn settle_question(
        &self,
        session: &str,
        id: u64,
        settles: impl FnOnce(&Question) -> Option<Result<Reply>>,
    ) {
        let mut pages = self.pages();
        let Some(waiting) = pages
            .questions
            .get_mut(session)
            .filter(|waiting| waiting.id == id)
        else {
            return;
        };
        if let Some(reply) = settles(&waiting.question)
            && let Some(answer) = waiting.answer.take()
        {
            let _ = answer.send(reply);
        }
    }

    fn withdraw_question(&self, session: &str, id: u64) {
        {
            let mut pages = self.pages();
            if pages.questions.get(session).is_none_or(|w| w.id != id) {
                return;
            }
            pages.questions.remove(session);
            pages.tell_the_pages_of(session, || PageRequest::Withdraw { id });
        }
        self.notify_the_block_running_in(session);
    }

    fn notify_the_block_running_in(&self, session: &str) {
        if let Some(block) = self.running_block_in(session) {
            self.notify(Change::Block {
                home: block.home,
                id: block.id,
            });
        }
    }
}

impl Core {
    pub fn button_run(&self, session: &str, group: &str, name: &str) -> Option<Block> {
        self.state()
            .blocks
            .iter()
            .find(|b| b.is_button(session, group, name))
            .cloned()
    }

    pub async fn start_and_run_button(
        self: &Arc<Self>,
        session: &str,
        group: &str,
        name: &str,
        starts: Starts,
    ) -> Result<Option<String>> {
        self.queue_button(session, group, name, true, starts).await
    }

    pub async fn run_button(
        self: &Arc<Self>,
        session: &str,
        group: &str,
        name: &str,
        starts: Starts,
    ) -> Result<Option<String>> {
        self.queue_button(session, group, name, false, starts).await
    }

    async fn queue_button(
        self: &Arc<Self>,
        session: &str,
        group: &str,
        name: &str,
        start: bool,
        starts: Starts,
    ) -> Result<Option<String>> {
        let previous = self.button_run(session, group, name);
        if previous
            .as_ref()
            .is_some_and(|b| matches!(b.state, BlockState::Running | BlockState::Queued))
        {
            return Err("button already running".into());
        }
        if start {
            crate::buttons::find(self, session, group, name)?;
            self.start_session(session).await?;
        }
        let button = crate::buttons::find(self, session, group, name)?;
        if !self.is_running(session).await {
            return Ok(None);
        }
        let mut block = Block::new(Home::Button, session, &button.script, HUMAN);
        block.name = Some(name.into());
        block.group = Some(group.into());
        let id = block.id.clone();
        let mut state = self.state();
        let current = state
            .blocks
            .iter()
            .find(|b| b.is_button(session, group, name));
        if current.map(|b| &b.id) != previous.as_ref().map(|b| &b.id) {
            return Err("button already running".into());
        }
        state.blocks.retain(|b| !b.is_button(session, group, name));
        state.blocks.push(block);
        if starts == Starts::WhenATerminalPageIsSized {
            state
                .started_by_a_terminal_page
                .insert(id.clone(), Instant::now());
        }
        self.queue_run(state, &id, None, None, false)?;
        Ok(Some(id))
    }
}
#[derive(Default)]
pub struct Labels {
    pub name: Option<String>,
    pub description: Option<String>,
    pub why: Option<String>,
}

pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn read_timeout(seconds: u64) -> Duration {
    Duration::from_secs(seconds.min(240))
}

#[test]
fn a_read_waits_at_most_four_minutes() {
    assert_eq!(read_timeout(u64::MAX), Duration::from_secs(240));
}

fn run_policy_of(state: &State, session: &str) -> Policy {
    state
        .persisted
        .settings
        .get(session)
        .map_or(Policy::Ask, |settings| settings.run_policy)
}

fn read_policy_of(state: &State, session: &str) -> Policy {
    state
        .persisted
        .settings
        .get(session)
        .map_or(Policy::Ask, |settings| settings.read_policy)
}

fn check_session_name(name: &str) -> Result<()> {
    if valid_name(name) {
        Ok(())
    } else {
        Err("names use a-z, 0-9, - and _".into())
    }
}

fn settings_kept_for_the_folders(persisted: &mut Persisted, sessions_dir: &Path) -> bool {
    let before = persisted.settings.clone();
    let old_sessions = std::mem::take(&mut persisted.sessions);
    let had_old_sessions = !old_sessions.is_empty();
    for old in old_sessions {
        persisted.settings.entry(old.name).or_insert(old.settings);
    }
    let folders = sessions::folder_names(sessions_dir);
    persisted.settings.retain(|name, _| folders.contains(name));
    for (name, settings) in &mut persisted.settings {
        move_block_seconds_into_the_folder(sessions_dir, name, settings);
    }
    had_old_sessions || persisted.settings != before
}

fn move_block_seconds_into_the_folder(
    sessions_dir: &Path,
    name: &str,
    settings: &mut SessionSettings,
) {
    let Some(limit) = settings.block_timeout_kept_in_the_state_file else {
        return;
    };
    let already_there = limit == Some(DEFAULT_BLOCK_TIMEOUT_SECS)
        || sessions::has_block_seconds(sessions_dir, name);
    if !already_there && let Err(error) = sessions::write_block_seconds(sessions_dir, name, limit) {
        tracing::error!("{error}");
        return;
    }
    settings.block_timeout_kept_in_the_state_file = None;
}

pub struct ListedSession {
    pub name: String,
    pub folder: Option<Folder>,
    pub settings: SessionSettings,
    pub running: bool,
}

fn keep_a_copy_once(file: &Path, copy: &Path) -> Result<()> {
    if copy.exists() {
        return Ok(());
    }
    std::fs::copy(file, copy)
        .map(|_| ())
        .map_err(|e| format!("{}: {e}", copy.display()))
}
