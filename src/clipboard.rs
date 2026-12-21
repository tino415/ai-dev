use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use crate::core::{COPY_TOO_LARGE, Core, LARGEST_COPY, Result, create_private_dir};

const LARGEST_REQUEST: u64 = 8 * LARGEST_COPY as u64;
const PAUSE_AFTER_A_FAILED_ACCEPT: Duration = Duration::from_millis(100);

#[derive(Deserialize)]
struct Request {
    session: String,
    copy: Option<String>,
    #[serde(default)]
    paste: bool,
}

pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join("runtime").join("clipboard.sock")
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
    let reply = match serde_json::from_str::<Request>(&line) {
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
        _ => json!({ "error": "the request is neither a copy nor a paste" }),
    };
    let _ = writing.write_all(format!("{reply}\n").as_bytes()).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[tokio::test]
    async fn the_clipboard_socket_is_readable_by_its_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = socket_path(dir.path());

        let _listener = listen(&path).unwrap();

        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            std::fs::metadata(path.parent().unwrap()).unwrap().mode() & 0o777,
            0o700
        );
    }
}
