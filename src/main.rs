use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::time::Duration;

use ai_dev::auth::{Auth, origin_as_browsers_send_it};
use ai_dev::core::Core;
use ai_dev::page_asks;
use ai_dev::pinentry;
use ai_dev::question::{Question, Reply};

const DEFAULT_LISTEN: &str = "127.0.0.1:7471";
const DEFAULT_TMUX_SOCKET: &str = "ai-dev";
const USAGE: &str = "usage: ai-dev serve | enroll | copy | paste \
| confirm [--passkey] TEXT | choose TEXT CHOICE... \
| pinentry [--otherwise PROGRAM] [ARGS]";
const ANSWERED_NO: i32 = 1;
const COULD_NOT_ASK: i32 = 2;

#[tokio::main]
async fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|command| command == "pinentry")
    {
        let answered = answer_as_pinentry(std::env::args_os().skip(2).collect());
        exit_unless_ok(answered.map_err(|error| format!("ai-dev pinentry: {error}")));
        return;
    }
    tracing_subscriber::fmt::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("serve") => serve().await,
        Some("enroll") => print_enroll_code(),
        Some("copy") => copy_stdin().map_err(|error| format!("ai-dev copy: {error}")),
        Some("paste") => print_the_clipboard().map_err(|error| format!("ai-dev paste: {error}")),
        Some("confirm") => exit_with_the_answer("ai-dev confirm", confirm(&args[1..])),
        Some("choose") => exit_with_the_answer("ai-dev choose", choose(&args[1..])),
        _ => Err(USAGE.to_string()),
    };
    exit_unless_ok(result);
}

fn exit_unless_ok(result: Result<(), String>) {
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn answer_as_pinentry(args: Vec<OsString>) -> Result<(), String> {
    keep_memory_out_of_core_dumps()?;
    let data_dir = data_dir();
    let user_data = std::env::var(pinentry::USER_DATA).unwrap_or_default();
    let session = pinentry::session_named_in(&user_data);
    if let [flag, program, args @ ..] = args.as_slice()
        && flag == "--otherwise"
        && !session.is_some_and(|session| page_asks::a_terminal_page_is_open(&data_dir, session))
    {
        let error = std::process::Command::new(program).args(args).exec();
        return Err(format!("{}: {error}", program.display()));
    }
    pinentry::answer_gpg_agent(std::io::stdin().lock(), std::io::stdout(), |question| {
        pinentry::ask_on_the_page_of(&data_dir, session, question)
            .inspect_err(|error| eprintln!("ai-dev pinentry: {error}"))
    })
    .map_err(|e| e.to_string())
}

fn exit_with_the_answer(command: &str, answer: Result<Reply, String>) -> ! {
    match answer {
        Ok(Reply::Yes) => std::process::exit(0),
        Ok(Reply::Picked(pick)) => {
            println!("{pick}");
            std::process::exit(0)
        }
        Ok(Reply::No | Reply::Dismissed) => std::process::exit(ANSWERED_NO),
        Ok(Reply::Passphrase(_)) => {
            eprintln!("{command}: the page answered with a passphrase nobody asked for");
            std::process::exit(COULD_NOT_ASK)
        }
        Err(error) => {
            eprintln!("{command}: {error}");
            std::process::exit(COULD_NOT_ASK)
        }
    }
}

fn confirm(args: &[String]) -> Result<Reply, String> {
    let (passkey, text) = match args {
        [flag, text] if flag == "--passkey" => (true, text),
        [text] if !text.starts_with("--") => (false, text),
        _ => return Err(USAGE.to_string()),
    };
    ask_the_page(&Question::yes_or_no(text, passkey)?)
}

fn choose(args: &[String]) -> Result<Reply, String> {
    let [text, choices @ ..] = args else {
        return Err(USAGE.to_string());
    };
    ask_the_page(&Question::pick(text, choices)?)
}

fn ask_the_page(question: &Question) -> Result<Reply, String> {
    page_asks::ask_the_page(&data_dir(), &session_of_this_terminal()?, question)
}

fn data_dir() -> PathBuf {
    std::env::var_os("AI_DEV_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share/ai-dev")
        })
}

fn origin() -> Result<String, String> {
    let address = std::env::var("AI_DEV_ORIGIN").unwrap_or_else(|_| {
        format!(
            "http://localhost:{}",
            DEFAULT_LISTEN.rsplit(':').next().unwrap_or("7471")
        )
    });
    origin_as_browsers_send_it(&address).map_err(|error| format!("AI_DEV_ORIGIN: {error}"))
}

fn print_enroll_code() -> Result<(), String> {
    let dir = data_dir();
    ai_dev::core::create_private_dir(&dir)?;
    println!("{}", Auth::create_enroll_code(&dir)?);
    Ok(())
}

fn copy_stdin() -> Result<(), String> {
    let session = session_of_this_terminal()?;
    let mut text = Vec::new();
    std::io::stdin()
        .read_to_end(&mut text)
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8(text).map_err(|_| "stdin is not UTF-8 text".to_string())?;
    page_asks::copy(&data_dir(), &session, text)
}

fn print_the_clipboard() -> Result<(), String> {
    let text = page_asks::paste(&data_dir(), &session_of_this_terminal()?)?;
    let mut stdout = std::io::stdout();
    stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(|e| e.to_string())
}

fn session_of_this_terminal() -> Result<String, String> {
    std::env::var("AI_DEV_SESSION")
        .ok()
        .filter(|session| !session.is_empty())
        .ok_or_else(|| "AI_DEV_SESSION is not set, run it inside an ai-dev session".to_string())
}

fn agent_token_file() -> PathBuf {
    std::env::var_os("AI_DEV_AGENT_TOKEN_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir().join("agent_token"))
}

fn keep_memory_out_of_core_dumps() -> Result<(), String> {
    match unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0 as libc::c_ulong) } {
        0 => Ok(()),
        _ => Err(format!(
            "cannot switch core dumps off: {}",
            std::io::Error::last_os_error()
        )),
    }
}

async fn serve() -> Result<(), String> {
    keep_memory_out_of_core_dumps()?;
    let dir = data_dir();
    let origin = origin()?;
    let socket = std::env::var("AI_DEV_TMUX_SOCKET").unwrap_or_else(|_| DEFAULT_TMUX_SOCKET.into());
    let core = Core::open(&dir, &origin, &socket)?;
    core.return_every_session_to_its_newest_line().await;
    core.restore_detached_sizes().await;
    let auth = std::sync::Arc::new(Auth::new(&dir, &origin, &agent_token_file())?);
    let origin_host = origin
        .split("://")
        .nth(1)
        .unwrap_or_default()
        .split('/')
        .next()
        .unwrap_or_default()
        .to_string();
    let listen = std::env::var("AI_DEV_LISTEN").unwrap_or_else(|_| DEFAULT_LISTEN.into());
    let allowed_hosts = vec![
        origin_host,
        "localhost".into(),
        "127.0.0.1".into(),
        listen.clone(),
    ];
    let app = ai_dev::app_router(std::sync::Arc::clone(&core), auth, allowed_hosts);

    let reaper = std::sync::Arc::clone(&core);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            reaper.reap_idle_sessions().await;
        }
    });

    let page_requests = page_asks::listen(&page_asks::socket_path(&dir))?;
    tokio::spawn(page_asks::answer_each_request(
        page_requests,
        std::sync::Arc::clone(&core),
    ));

    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .map_err(|e| e.to_string())?;
    tracing::info!("ai-dev listening on {listen}, data in {}", dir.display());
    axum::serve(listener, app).await.map_err(|e| e.to_string())
}
