use std::sync::Arc;
use std::time::{Duration, Instant};

use ai_dev::auth::Auth;
use ai_dev::core::Core;
use ai_dev::model::*;
use ai_dev::question::{Passphrase, Question, Reply};
use ai_dev::tmux::{TerminalSize, Tmux, strip_terminal_escapes};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const ORIGIN: &str = "http://localhost:7471";
const WAIT: Duration = Duration::from_secs(10);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Server {
    dir: TempDir,
    address: String,
    core: Arc<Core>,
    cookie: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::process::Command::new("tmux")
            .args(["-L", self.core.tmux_socket(), "kill-server"])
            .output();
    }
}

async fn server_with_a_shell_session() -> Server {
    server_with_a_shell_run_as(Preset::Bash).await
}

async fn server_with_a_shell_run_as(preset: Preset) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(dir.path(), ORIGIN, &format!("aidev-test-{}", short_id())).unwrap();
    let auth = Arc::new(Auth::new(dir.path(), ORIGIN, &dir.path().join("agent_token")).unwrap());
    let cookie = auth.open_session().split(';').next().unwrap().to_string();
    core.save_session(Session::from_preset("sh", preset, "bash --norc", &[]))
        .unwrap();
    let app = ai_dev::app_router(
        Arc::clone(&core),
        auth,
        vec!["127.0.0.1".into(), "localhost".into()],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Server {
        dir,
        address,
        core,
        cookie,
    }
}

async fn server_with_a_running_shell() -> Server {
    let server = server_with_a_shell_session().await;
    server.core.start_session("sh").await.unwrap();
    server
}

impl Server {
    async fn open_terminal(
        &self,
        origin: &str,
        signed_in: bool,
        cols: u16,
        rows: u16,
    ) -> Result<Socket, Error> {
        let url = format!(
            "ws://{}/sessions/sh/terminal/socket?cols={cols}&rows={rows}",
            self.address
        );
        let mut request = url.into_client_request().unwrap();
        request
            .headers_mut()
            .insert("origin", origin.parse().unwrap());
        if signed_in {
            request
                .headers_mut()
                .insert("cookie", self.cookie.parse().unwrap());
        }
        tokio_tungstenite::connect_async(request)
            .await
            .map(|(socket, _)| socket)
    }

    async fn window(&self, format: &str) -> String {
        self.tmux(&["display", "-p", "-t", "=sh:", format]).await
    }

    async fn tmux(&self, args: &[&str]) -> String {
        let output = tokio::process::Command::new("tmux")
            .args(["-L", self.core.tmux_socket()])
            .args(args)
            .output()
            .await
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    async fn wait_for_window(&self, format: &str, expected: &str) {
        let deadline = Instant::now() + WAIT;
        loop {
            let now = self.window(format).await;
            if now == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "window {format} stayed {now}, expected {expected}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

fn handshake_status(result: Result<Socket, Error>) -> u16 {
    match result {
        Ok(_) => 101,
        Err(Error::Http(response)) => response.status().as_u16(),
        Err(other) => panic!("the handshake failed without an answer: {other}"),
    }
}

async fn screen_until(socket: &mut Socket, what: &str, shows: impl Fn(&str) -> bool) -> String {
    let deadline = tokio::time::Instant::now() + WAIT;
    let mut bytes = Vec::new();
    loop {
        let screen = strip_terminal_escapes(&String::from_utf8_lossy(&bytes));
        if shows(&screen) {
            return screen;
        }
        match tokio::time::timeout_at(deadline, socket.next()).await {
            Ok(Some(Ok(Message::Binary(chunk)))) => bytes.extend_from_slice(&chunk),
            Ok(Some(Ok(_))) => {}
            other => panic!("waited for {what}, got {other:?}; screen so far:\n{screen}"),
        }
    }
}

async fn next_state(socket: &mut Socket, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        match tokio::time::timeout_at(deadline, socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let state: Value = serde_json::from_str(&text).unwrap();
                if wanted(&state) {
                    return state;
                }
            }
            Ok(Some(Ok(_))) => {}
            other => panic!("waited for {what}, got {other:?}"),
        }
    }
}

fn printed_by_the_shell(screen: &str, text: &str) -> bool {
    screen
        .match_indices(text)
        .any(|(at, _)| !screen[..at].ends_with("echo "))
}

#[tokio::test]
async fn the_terminal_page_lets_the_phone_keyboard_shrink_it() {
    let server = server_with_a_shell_session().await;
    let page = reqwest::Client::new()
        .get(format!("http://{}/sessions/sh/terminal", server.address))
        .header("cookie", &server.cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let viewport = "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1,interactive-widget=resizes-content\">";
    assert!(page.contains(viewport), "{page}");
}

#[tokio::test]
async fn typing_through_the_socket_reaches_the_shell_and_its_output_comes_back() {
    let server = server_with_a_running_shell().await;
    let mut socket = server.open_terminal(ORIGIN, true, 100, 30).await.unwrap();

    socket
        .send(Message::binary(b"echo t-ok\r".to_vec()))
        .await
        .unwrap();

    screen_until(&mut socket, "t-ok printed by the shell", |screen| {
        printed_by_the_shell(screen, "t-ok")
    })
    .await;
}

#[tokio::test]
async fn a_handshake_from_another_origin_gets_no_switch() {
    let server = server_with_a_running_shell().await;

    let status = handshake_status(
        server
            .open_terminal("http://evil.example", true, 80, 24)
            .await,
    );

    assert_eq!(status, 403);
}

#[tokio::test]
async fn a_signed_out_handshake_gets_no_switch() {
    let server = server_with_a_running_shell().await;

    let status = handshake_status(server.open_terminal(ORIGIN, false, 80, 24).await);

    assert_ne!(status, 101);
}

#[tokio::test]
async fn a_stopped_session_gets_no_switch() {
    let server = server_with_a_shell_session().await;

    let status = handshake_status(server.open_terminal(ORIGIN, true, 80, 24).await);

    assert_eq!(status, 409);
}

#[tokio::test]
async fn the_session_fits_the_page_while_open_and_goes_back_to_220_by_50_after() {
    let server = server_with_a_running_shell().await;
    let mut socket = server.open_terminal(ORIGIN, true, 100, 30).await.unwrap();
    server.wait_for_window("#{window_width}", "100").await;

    socket
        .send(Message::text(
            json!({ "resize": { "cols": 50, "rows": 20 } }).to_string(),
        ))
        .await
        .unwrap();
    server.wait_for_window("#{window_width}", "50").await;

    socket.close(None).await.unwrap();
    server
        .wait_for_window("#{window_width}x#{window_height}", "220x50")
        .await;

    let _second = server.open_terminal(ORIGIN, true, 60, 25).await.unwrap();
    server.wait_for_window("#{window_width}", "60").await;
}

#[tokio::test]
async fn the_page_hears_which_block_runs_when_it_ends_and_when_the_session_stops() {
    let server = server_with_a_running_shell().await;
    let mut socket = server.open_terminal(ORIGIN, true, 80, 24).await.unwrap();
    next_state(&mut socket, "no block running", |state| {
        state == &json!({ "running_block": null, "running_line": null })
    })
    .await;

    let block = propose(&server.core, "sleeper", "sleep 1");
    server.core.approve_run(&block.id, None, None).unwrap();
    next_state(&mut socket, "the block running", |state| {
        state
            == &json!({
                "running_block": block.id,
                "running_line": "Block sleeper is running here: what you type goes into its output.",
            })
    })
    .await;
    next_state(&mut socket, "the block ended", |state| {
        state == &json!({ "ended": block.id })
    })
    .await;

    server.core.stop_session("sh").await;
    next_state(&mut socket, "the session stopped", |state| {
        state == &json!({ "session": "stopped" })
    })
    .await;
}

fn propose(core: &Arc<Core>, name: &str, code: &str) -> Block {
    core.propose_block(
        "sh",
        code,
        "agent-a",
        &ai_dev::core::Explanation {
            name,
            description: "Runs the code.",
            why: "to test it",
        },
    )
    .unwrap()
}

async fn wait_for_the_block_to_end(core: &Core, id: &str) -> Block {
    let deadline = Instant::now() + WAIT;
    loop {
        let block = core.block(id).unwrap();
        if block.state.has_ended() {
            return block;
        }
        assert!(
            Instant::now() < deadline,
            "block {id} never ended: {block:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_block_run_from_a_page_starts_once_the_terminal_page_sized_the_session() {
    let server = server_with_a_running_shell().await;
    let block = propose(&server.core, "sized", "echo sized");
    server.core.start_when_a_terminal_page_is_sized(&block.id);
    server.core.approve_run(&block.id, None, None).unwrap();

    let mut socket = server.open_terminal(ORIGIN, true, 100, 30).await.unwrap();
    socket
        .send(Message::text(
            json!({ "resize": { "cols": 44, "rows": 20 } }).to_string(),
        ))
        .await
        .unwrap();

    let done = wait_for_the_block_to_end(&server.core, &block.id).await;
    assert_eq!(done.columns, Some(44));
}

#[tokio::test]
async fn keys_typed_on_the_page_go_into_the_running_block_and_mark_it() {
    let server = server_with_a_running_shell().await;
    let mut socket = server.open_terminal(ORIGIN, true, 80, 24).await.unwrap();
    let block = propose(
        &server.core,
        "answer",
        "echo as''king; read -r answer; echo \"got $answer\"",
    );
    server.core.approve_run(&block.id, None, None).unwrap();
    screen_until(&mut socket, "the block asking", |screen| {
        screen.contains("asking")
    })
    .await;

    socket
        .send(Message::text(json!({ "typed": true }).to_string()))
        .await
        .unwrap();
    socket
        .send(Message::binary(b"yes\r".to_vec()))
        .await
        .unwrap();

    let done = wait_for_the_block_to_end(&server.core, &block.id).await;
    assert!(done.typed_into);
    assert!(done.output.unwrap().contains("got yes"));
}

async fn page_of(server: &Server, path: &str) -> String {
    reqwest::Client::new()
        .get(format!("http://{}{path}", server.address))
        .header("cookie", &server.cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
}

async fn wait_for_the_block_to_run(core: &Core, id: &str) {
    let deadline = Instant::now() + WAIT;
    while core.block(id).unwrap().state != BlockState::Running {
        assert!(Instant::now() < deadline, "block {id} never ran");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn the_page_of_a_running_block_says_while_a_question_waits_in_its_session() {
    const QUESTION_LINE: &str = "<div class=\"why question\">A program in this session asks a question: open the terminal to answer.</div>";
    let server = server_with_a_running_shell().await;
    let block = propose(&server.core, "asker", "sleep 30");
    server.core.approve_run(&block.id, None, None).unwrap();
    wait_for_the_block_to_run(&server.core, &block.id).await;
    let path = format!("/b/{}", block.id);
    assert!(!page_of(&server, &path).await.contains(QUESTION_LINE));

    let asked = tokio::spawn({
        let core = Arc::clone(&server.core);
        async move {
            core.ask("sh", Question::yes_or_no("Go on?", false).unwrap())
                .await
        }
    });
    while !server.core.a_question_waits_in("sh") {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    assert!(page_of(&server, &path).await.contains(QUESTION_LINE));
    asked.abort();
    let _ = asked.await;
    assert!(!page_of(&server, &path).await.contains(QUESTION_LINE));
}

#[tokio::test]
async fn a_passphrase_typed_on_one_page_only_takes_the_bar_away_on_the_other() {
    let server = server_with_a_running_shell().await;
    let mut answering = server.open_terminal(ORIGIN, true, 80, 24).await.unwrap();
    let mut watching = server.open_terminal(ORIGIN, true, 80, 24).await.unwrap();
    for page in [&mut answering, &mut watching] {
        next_state(page, "the page opened", |state| {
            state.get("running_block").is_some()
        })
        .await;
    }
    let asked = tokio::spawn({
        let core = Arc::clone(&server.core);
        async move {
            core.ask("sh", Question::passphrase("Unlock", "Passphrase", None))
                .await
        }
    });
    let is_a_question = |state: &Value| state.get("question").is_some();
    let bar = next_state(&mut answering, "the bar", is_a_question).await;
    let id = bar["question"]["id"].clone();
    assert_eq!(
        bar["question"],
        json!({ "id": id, "asks": "passphrase", "text": "Unlock", "prompt": "Passphrase", "error": null })
    );
    assert_eq!(
        next_state(&mut watching, "the same bar", is_a_question).await,
        bar
    );

    answering
        .send(Message::text(
            json!({ "question": { "id": id, "passphrase": "correct horse" } }).to_string(),
        ))
        .await
        .unwrap();

    assert_eq!(
        next_state(&mut watching, "any frame after the answer", |_| true).await,
        json!({ "question": { "id": id, "withdrawn": true } })
    );
    assert_eq!(
        asked.await.unwrap(),
        Ok(Reply::Passphrase(Passphrase("correct horse".into())))
    );
    server.core.stop_session("sh").await;
    let last = next_state(&mut watching, "the session stopped", |state| {
        assert!(!state.to_string().contains("correct horse"), "{state}");
        state.get("session").is_some()
    })
    .await;
    assert_eq!(last, json!({ "session": "stopped" }));
}

async fn send_frame(socket: &mut Socket, frame: Value) {
    socket.send(Message::text(frame.to_string())).await.unwrap();
}

async fn type_letter_by_letter(socket: &mut Socket, text: &str) {
    for letter in text.bytes() {
        send_frame(socket, json!({ "typed": true })).await;
        socket.send(Message::binary(vec![letter])).await.unwrap();
    }
}

async fn print_300_lines(socket: &mut Socket) {
    socket
        .send(Message::binary(b"seq 1 300; echo all-''printed\r".to_vec()))
        .await
        .unwrap();
    screen_until(socket, "300 lines printed", |screen| {
        screen.contains("all-printed")
    })
    .await;
}

async fn a_page_over_300_lines(server: &Server) -> Socket {
    let mut socket = server.open_terminal(ORIGIN, true, 80, 24).await.unwrap();
    print_300_lines(&mut socket).await;
    socket
}

async fn scroll_up_20_lines(server: &Server, socket: &mut Socket) {
    send_frame(socket, json!({ "scroll": -20 })).await;
    server.wait_for_window("#{scroll_position}", "20").await;
}

async fn text_written_to(file: &std::path::Path) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        match std::fs::read_to_string(file) {
            Ok(text) if text.ends_with('\n') => return text.trim_end().to_string(),
            _ if Instant::now() > deadline => return "nothing".into(),
            _ => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

#[tokio::test]
async fn a_started_session_leaves_the_mouse_to_the_page() {
    let server = server_with_a_running_shell().await;

    assert_eq!(server.tmux(&["show", "-gv", "mouse"]).await, "off");
}

#[tokio::test]
async fn a_scroll_of_100000_lines_moves_200() {
    let server = server_with_a_running_shell().await;
    let mut socket = a_page_over_300_lines(&server).await;

    send_frame(&mut socket, json!({ "scroll": -100_000 })).await;

    server.wait_for_window("#{pane_in_mode}", "1").await;
    server.wait_for_window("#{scroll_position}", "200").await;
}

#[tokio::test]
async fn a_scroll_frame_that_is_not_a_number_does_nothing() {
    let server = server_with_a_running_shell().await;
    let mut socket = a_page_over_300_lines(&server).await;

    for scroll in [
        json!("-20"),
        json!("-20 ; kill-server"),
        json!(-1.5),
        json!([-20]),
        json!(null),
        json!(0),
    ] {
        send_frame(&mut socket, json!({ "scroll": scroll })).await;
    }
    socket
        .send(Message::binary(b"echo after-the-frames\r".to_vec()))
        .await
        .unwrap();

    screen_until(&mut socket, "the shell still reads keys", |screen| {
        printed_by_the_shell(screen, "after-the-frames")
    })
    .await;
    assert_eq!(server.window("#{pane_in_mode}").await, "0");
}

#[tokio::test]
async fn a_line_typed_while_scrolled_up_reaches_the_shell_whole() {
    let server = server_with_a_running_shell().await;
    let mut socket = a_page_over_300_lines(&server).await;
    let written = server.dir.path().join("typed");
    scroll_up_20_lines(&server, &mut socket).await;

    type_letter_by_letter(
        &mut socket,
        &format!("echo typed-while-scrolled > {}\r", written.display()),
    )
    .await;

    assert_eq!(text_written_to(&written).await, "typed-while-scrolled");
    assert_eq!(server.window("#{pane_in_mode}").await, "0");
}

#[tokio::test]
async fn keys_on_one_page_arrive_while_another_page_scrolls() {
    const LETTERS: &str = "abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz";
    let server = server_with_a_running_shell().await;
    let mut typing = a_page_over_300_lines(&server).await;
    let mut scrolling = server.open_terminal(ORIGIN, true, 80, 24).await.unwrap();
    let written = server.dir.path().join("typed");
    let scrolls = tokio::spawn(async move {
        loop {
            send_frame(&mut scrolling, json!({ "scroll": -1 })).await;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    server.wait_for_window("#{pane_in_mode}", "1").await;

    for letter in format!("echo {LETTERS} > {}\r", written.display()).chars() {
        type_letter_by_letter(&mut typing, &letter.to_string()).await;
        tokio::time::sleep(Duration::from_millis(7)).await;
    }

    assert_eq!(text_written_to(&written).await, LETTERS);
    scrolls.abort();
}

#[tokio::test]
async fn a_resize_while_scrolled_up_goes_back_to_the_newest_line() {
    let server = server_with_a_running_shell().await;
    let mut socket = a_page_over_300_lines(&server).await;
    scroll_up_20_lines(&server, &mut socket).await;

    send_frame(&mut socket, json!({ "resize": { "cols": 50, "rows": 20 } })).await;

    server.wait_for_window("#{window_width}", "50").await;
    server.wait_for_window("#{pane_in_mode}", "0").await;
}

#[tokio::test]
async fn closing_the_last_page_leaves_no_session_scrolled() {
    let server = server_with_a_running_shell().await;
    let plain_tmux = Tmux::new(server.core.tmux_socket(), server.dir.path());
    let _plain_attach = plain_tmux
        .attach_client("sh", TerminalSize { cols: 80, rows: 24 })
        .unwrap();
    server.wait_for_window("#{session_attached}", "1").await;
    let mut socket = a_page_over_300_lines(&server).await;
    scroll_up_20_lines(&server, &mut socket).await;

    socket.close(None).await.unwrap();

    server.wait_for_window("#{session_attached}", "1").await;
    server.wait_for_window("#{pane_in_mode}", "0").await;
}

#[tokio::test]
async fn closing_a_page_of_another_size_goes_back_to_the_newest_line_on_the_page_left_open() {
    let server = server_with_a_running_shell().await;
    let mut staying = a_page_over_300_lines(&server).await;
    let mut leaving = server.open_terminal(ORIGIN, true, 50, 20).await.unwrap();
    server.wait_for_window("#{window_width}", "50").await;
    scroll_up_20_lines(&server, &mut staying).await;

    leaving.close(None).await.unwrap();

    server.wait_for_window("#{window_width}", "80").await;
    server.wait_for_window("#{pane_in_mode}", "0").await;
}

#[tokio::test]
async fn closing_a_page_of_the_same_size_leaves_the_other_page_where_it_scrolled() {
    let server = server_with_a_running_shell().await;
    let mut staying = a_page_over_300_lines(&server).await;
    let mut leaving = server.open_terminal(ORIGIN, true, 80, 24).await.unwrap();
    server.wait_for_window("#{session_attached}", "2").await;
    scroll_up_20_lines(&server, &mut staying).await;

    leaving.close(None).await.unwrap();

    server.wait_for_window("#{session_attached}", "1").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(server.window("#{scroll_position}").await, "20");
}

#[tokio::test]
async fn a_scroll_and_a_key_leave_a_view_open_that_tmux_keys_opened() {
    let server = server_with_a_running_shell().await;
    let mut socket = a_page_over_300_lines(&server).await;
    server.tmux(&["copy-mode", "-t", "=sh:"]).await;

    scroll_up_20_lines(&server, &mut socket).await;
    server.wait_for_window("#{copy_cursor_y}", "22").await;
    for lines_up in 1..=3 {
        send_frame(&mut socket, json!({ "typed": true })).await;
        socket
            .send(Message::binary(b"\x1b[A".to_vec()))
            .await
            .unwrap();
        server
            .wait_for_window("#{copy_cursor_y}", &(22 - lines_up).to_string())
            .await;
    }
}

#[tokio::test]
async fn a_scroll_in_a_view_of_tmux_output_moves_that_view() {
    let server = server_with_a_running_shell().await;
    let mut socket = a_page_over_300_lines(&server).await;
    server.tmux(&["run-shell", "-t", "=sh:", "seq 1 100"]).await;
    server.wait_for_window("#{pane_mode}", "view-mode").await;
    server
        .tmux(&["send-keys", "-t", "=sh:", "-X", "history-bottom"])
        .await;

    send_frame(&mut socket, json!({ "scroll": -5 })).await;

    server
        .wait_for_window("#{pane_mode} #{scroll_position}", "view-mode 5")
        .await;
}

#[tokio::test]
async fn a_key_typed_in_another_window_leaves_no_window_scrolled() {
    let server = server_with_a_running_shell().await;
    let mut socket = a_page_over_300_lines(&server).await;
    scroll_up_20_lines(&server, &mut socket).await;
    let scrolled_pane = server.window("#{pane_id}").await;
    server.tmux(&["new-window", "-t", "=sh:", "cat"]).await;

    type_letter_by_letter(&mut socket, "x").await;
    server.wait_for_window("#{cursor_x}", "1").await;

    let in_mode = [
        "display-message",
        "-p",
        "-t",
        &scrolled_pane,
        "#{pane_in_mode}",
    ];
    assert_eq!(server.tmux(&in_mode).await, "0");
}

#[tokio::test]
async fn interrupt_while_scrolled_up_ends_the_running_program() {
    let server = server_with_a_shell_run_as(Preset::Iex).await;
    server.core.start_session("sh").await.unwrap();
    let mut socket = a_page_over_300_lines(&server).await;
    let block = propose(&server.core, "sleeper", "sleep 30");
    server.core.approve_run(&block.id, None, None).unwrap();
    server
        .wait_for_window("#{pane_current_command}", "sleep")
        .await;
    scroll_up_20_lines(&server, &mut socket).await;

    server.core.interrupt_block(&block.id).await.unwrap();

    server
        .wait_for_window("#{pane_current_command}", "bash")
        .await;
}
