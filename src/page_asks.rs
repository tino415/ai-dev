use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use crate::core::{COPY_TOO_LARGE, Core, LARGEST_COPY, Result, create_private_dir};
use crate::question::{Asks, Labels, Passphrase, Question, Reply};

const LARGEST_REQUEST: u64 = 8 * LARGEST_COPY as u64;
const TERMINAL_PAGE_CHECK_WAIT: Duration = Duration::from_secs(2);
const PAUSE_AFTER_A_FAILED_ACCEPT: Duration = Duration::from_millis(100);

#[derive(Deserialize)]
struct Request {
    session: String,
    copy: Option<String>,
    #[serde(default)]
    paste: bool,
    confirm: Option<String>,
    #[serde(default)]
    passkey: bool,
    choose: Option<String>,
    #[serde(default)]
    choices: Vec<String>,
    #[serde(default)]
    terminal_page_open: bool,
    pinentry: Option<GpgPrompt>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "asks", rename_all = "lowercase")]
enum GpgPrompt {
    Passphrase {
        text: String,
        prompt: String,
        error: Option<String>,
    },
    Confirm {
        text: String,
        #[serde(flatten)]
        labels: Labels,
    },
    Notice {
        text: String,
        ok: String,
    },
}

impl GpgPrompt {
    fn question(&self) -> Question {
        match self {
            GpgPrompt::Passphrase {
                text,
                prompt,
                error,
            } => Question::passphrase(text, prompt, error.as_deref()),
            GpgPrompt::Confirm { text, labels } => {
                Question::yes_or_no_from_gpg(text, labels.clone())
            }
            GpgPrompt::Notice { text, ok } => Question::notice(text, ok),
        }
    }
}

pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join("runtime").join("page-asks.sock")
}

pub fn copy(data_dir: &Path, session: &str, text: String) -> Result<()> {
    if text.len() > LARGEST_COPY {
        return Err(COPY_TOO_LARGE.into());
    }
    ask(data_dir, json!({ "session": session, "copy": text })).map(|_| ())
}

pub fn paste(data_dir: &Path, session: &str) -> Result<String> {
    let reply = ask(data_dir, json!({ "session": session, "paste": true }))?;
    reply["text"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("ai-dev answered without text: {reply}"))
}

pub fn ask_the_page(data_dir: &Path, session: &str, question: &Question) -> Result<Reply> {
    let reply = ask(data_dir, request_asking(session, question))?;
    if let Some(passphrase) = reply["passphrase"].as_str() {
        return Ok(Reply::Passphrase(Passphrase(passphrase.to_string())));
    }
    match (reply["reply"].as_str(), reply["pick"].as_str()) {
        (Some("yes"), _) => Ok(Reply::Yes),
        (Some("no"), _) => Ok(Reply::No),
        (Some("dismissed"), _) => Ok(Reply::Dismissed),
        (_, Some(pick)) => Ok(Reply::Picked(pick.to_string())),
        _ => Err(format!("ai-dev answered without a reply: {reply}")),
    }
}

fn request_asking(session: &str, question: &Question) -> Value {
    let text = question.text.clone();
    let from_gpg = |prompt: GpgPrompt| json!({ "session": session, "pinentry": prompt });
    match &question.asks {
        Asks::YesOrNo {
            passkey,
            labels: None,
        } => json!({ "session": session, "confirm": text, "passkey": passkey }),
        Asks::YesOrNo {
            labels: Some(labels),
            ..
        } => from_gpg(GpgPrompt::Confirm {
            text,
            labels: labels.clone(),
        }),
        Asks::Pick(choices) => json!({ "session": session, "choose": text, "choices": choices }),
        Asks::Passphrase { prompt, error } => from_gpg(GpgPrompt::Passphrase {
            text,
            prompt: prompt.clone(),
            error: error.clone(),
        }),
        Asks::Notice { ok } => from_gpg(GpgPrompt::Notice {
            text,
            ok: ok.clone(),
        }),
    }
}

pub fn a_terminal_page_is_open(data_dir: &Path, session: &str) -> bool {
    let (answer, answered) = std::sync::mpsc::channel();
    let data_dir = data_dir.to_path_buf();
    let request = json!({ "session": session, "terminal_page_open": true });
    std::thread::spawn(move || answer.send(ask(&data_dir, request)));
    matches!(
        answered.recv_timeout(TERMINAL_PAGE_CHECK_WAIT),
        Ok(Ok(reply)) if reply["open"] == true
    )
}

fn ask(data_dir: &Path, request: Value) -> Result<Value> {
    let mut stream = std::os::unix::net::UnixStream::connect(socket_path(data_dir))
        .map_err(|_| "ai-dev is not running".to_string())?;
    writeln!(stream, "{request}").map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(stream)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let reply: Value =
        serde_json::from_str(&line).map_err(|_| "ai-dev closed without an answer".to_string())?;
    match reply["error"].as_str() {
        Some(error) => Err(error.to_string()),
        None => Ok(reply),
    }
}

pub fn listen(path: &Path) -> Result<UnixListener> {
    if let Some(folder) = path.parent() {
        create_private_dir(folder)?;
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    if std::os::unix::net::UnixStream::connect(path).is_ok() {
        return Err(format!("{}: another ai-dev answers there", path.display()));
    }
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(listener)
}

pub async fn answer_each_request(listener: UnixListener, core: Arc<Core>) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(answer(stream, Arc::clone(&core)));
            }
            Err(_) => tokio::time::sleep(PAUSE_AFTER_A_FAILED_ACCEPT).await,
        }
    }
}

async fn answer(stream: UnixStream, core: Arc<Core>) {
    let (reading, mut writing) = stream.into_split();
    let mut line = String::new();
    let mut reader = tokio::io::BufReader::new(reading.take(LARGEST_REQUEST));
    if reader.read_line(&mut line).await.is_err() {
        return;
    }
    let reply = tokio::select! {
        reply = reply_to(&line, &core) => reply,
        () = closed_by_the_client(&mut reader) => return,
    };
    let _ = writing.write_all(format!("{reply}\n").as_bytes()).await;
}

async fn closed_by_the_client(reader: &mut (impl tokio::io::AsyncRead + Unpin)) {
    let mut byte = [0u8; 1];
    while matches!(reader.read(&mut byte).await, Ok(1..)) {}
}

async fn reply_to(line: &str, core: &Core) -> Value {
    match serde_json::from_str::<Request>(line) {
        Ok(Request {
            session,
            copy: Some(text),
            ..
        }) => match core.write_clipboard(&session, text).await {
            Ok(()) => json!({ "ok": true }),
            Err(error) => json!({ "error": error }),
        },
        Ok(Request {
            session,
            paste: true,
            ..
        }) => match core.read_clipboard(&session).await {
            Ok(text) => json!({ "text": text }),
            Err(error) => json!({ "error": error }),
        },
        Ok(Request {
            session,
            confirm: Some(text),
            passkey,
            ..
        }) => match Question::yes_or_no(&text, passkey) {
            Ok(question) => reply_of(core.ask(&session, question).await),
            Err(error) => json!({ "error": error }),
        },
        Ok(Request {
            session,
            choose: Some(text),
            choices,
            ..
        }) => match Question::pick(&text, &choices) {
            Ok(question) => reply_of(core.ask(&session, question).await),
            Err(error) => json!({ "error": error }),
        },
        Ok(Request {
            session,
            terminal_page_open: true,
            ..
        }) => match core.a_terminal_page_is_open_on(&session) {
            Ok(open) => json!({ "open": open }),
            Err(error) => json!({ "error": error }),
        },
        Ok(Request {
            session,
            pinentry: Some(prompt),
            ..
        }) => reply_of(core.ask(&session, prompt.question()).await),
        _ => json!({ "error": "the request is neither a copy, a paste nor a question" }),
    }
}

fn reply_of(answer: Result<Reply>) -> Value {
    match answer {
        Ok(Reply::Yes) => json!({ "reply": "yes" }),
        Ok(Reply::No) => json!({ "reply": "no" }),
        Ok(Reply::Dismissed) => json!({ "reply": "dismissed" }),
        Ok(Reply::Picked(pick)) => json!({ "pick": pick }),
        Ok(Reply::Passphrase(passphrase)) => json!({ "passphrase": passphrase }),
        Err(error) => json!({ "error": error }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[tokio::test]
    async fn the_socket_is_readable_by_its_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = socket_path(dir.path());

        let _listener = listen(&path).unwrap();

        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            std::fs::metadata(path.parent().unwrap()).unwrap().mode() & 0o777,
            0o700
        );
    }

    #[tokio::test]
    async fn a_second_server_leaves_the_running_servers_socket_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = socket_path(dir.path());
        let _running = listen(&path).unwrap();

        let second = listen(&path);

        assert!(second.is_err());
        assert!(std::os::unix::net::UnixStream::connect(&path).is_ok());
    }
}
