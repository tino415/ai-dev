use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::Arc;
use std::time::Duration;

use ai_dev::core::{Core, PageRequest, TerminalPage};
use ai_dev::model::{Preset, Session};
use ai_dev::page_asks;
use ai_dev::question::{Asks, Labels, PageReply, Passphrase, Question};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const WAIT: Duration = Duration::from_secs(10);
const DESCRIPTION: &str = "Please enter the passphrase to unlock the OpenPGP secret key:\n\
\"Dev Owner <owner@example.com>\"\n255-bit EDDSA key, ID 1A2B3C4D5E6F7081,\ncreated 2025-03-02.";
const OPENING_OF_GNUPG_2_4_9: &str = "\
OPTION pinentry-user-data=ai-dev:dev
OPTION no-grab
OPTION ttyname=/dev/pts/3
OPTION ttytype=xterm-256color
OPTION lc-ctype=en_US.UTF-8
OPTION lc-messages=en_US.UTF-8
OPTION allow-external-password-cache
OPTION allow-emacs-prompt
OPTION default-ok=_OK
OPTION default-cancel=_Cancel
OPTION default-yes=_Yes
OPTION default-no=_No
OPTION default-prompt=PIN:
OPTION default-pwmngr=_Save in password manager
OPTION default-cf-visi=Do you really want to make your passphrase visible on the screen?
OPTION default-tt-visi=Make passphrase visible
OPTION default-tt-hide=Hide passphrase
OPTION default-capshint=Caps Lock is on
OPTION touch-file=/run/user/1000/gnupg/S.gpg-agent
OPTION owner=4242/1000 host
GETINFO flavor
GETINFO version
GETINFO ttyinfo
GETINFO pid
SETKEYINFO n/0123456789ABCDEF0123456789ABCDEF01234567
SETDESC Please enter the passphrase to unlock the OpenPGP secret key:%0A%22Dev Owner <owner@example.com>%22%0A255-bit EDDSA key, ID 1A2B3C4D5E6F7081,%0Acreated 2025-03-02.
SETPROMPT Passphrase:";

struct AiDev {
    dir: TempDir,
    core: Arc<Core>,
}

async fn ai_dev_with_the_session_dev() -> AiDev {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(dir.path(), "http://localhost:7471", "aidev-test-pinentry").unwrap();
    core.save_session(Session::from_preset(
        "dev",
        Preset::Bash,
        "bash --norc",
        &[],
    ))
    .unwrap();
    let requests = page_asks::listen(&page_asks::socket_path(dir.path())).unwrap();
    tokio::spawn(page_asks::answer_each_request(requests, Arc::clone(&core)));
    AiDev { dir, core }
}

struct PageOfDev {
    core: Arc<Core>,
    page: TerminalPage,
}

impl PageOfDev {
    fn open(ai_dev: &AiDev) -> PageOfDev {
        PageOfDev {
            core: Arc::clone(&ai_dev.core),
            page: ai_dev.core.open_terminal_page("dev"),
        }
    }

    async fn next_request(&mut self) -> PageRequest {
        tokio::time::timeout(WAIT, self.page.requests.recv())
            .await
            .expect("the page hears a request")
            .unwrap()
    }

    async fn answer(&mut self, reply: PageReply) -> Question {
        let PageRequest::Ask { id, question } = self.next_request().await else {
            panic!("the page was not asked");
        };
        self.core.answer_question("dev", id, reply);
        let PageRequest::Withdraw { id: withdrawn } = self.next_request().await else {
            panic!("the answered bar stayed");
        };
        assert_eq!(withdrawn, id);
        question
    }
}

fn pinentry(data_dir: &Path, session: &str) -> Command {
    let mut pinentry = Command::new(env!("CARGO_BIN_EXE_ai-dev"));
    pinentry
        .arg("pinentry")
        .env_clear()
        .env("AI_DEV_HOME", data_dir)
        .env("PINENTRY_USER_DATA", format!("ai-dev:{session}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    pinentry
}

struct ScriptedAgent {
    pinentry: Child,
    commands: ChildStdin,
    responses: Lines<BufReader<ChildStdout>>,
}

impl ScriptedAgent {
    async fn start(ai_dev: &AiDev) -> ScriptedAgent {
        let mut pinentry = pinentry(ai_dev.dir.path(), "dev").spawn().unwrap();
        let mut agent = ScriptedAgent {
            commands: pinentry.stdin.take().unwrap(),
            responses: BufReader::new(pinentry.stdout.take().unwrap()).lines(),
            pinentry,
        };
        assert_eq!(agent.next_line().await, "OK Pleased to meet you");
        agent
    }

    async fn next_line(&mut self) -> String {
        tokio::time::timeout(WAIT, self.responses.next_line())
            .await
            .expect("a response line")
            .unwrap()
            .expect("the pinentry still runs")
    }

    async fn write(&mut self, command: &str) {
        self.commands
            .write_all(format!("{command}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn response(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        loop {
            let line = self.next_line().await;
            let data = line.starts_with("D ");
            assert!(
                data || line.starts_with("OK") || line.starts_with("ERR "),
                "not a line of the protocol: {line}"
            );
            lines.push(line);
            if !data {
                return lines;
            }
        }
    }

    async fn send(&mut self, command: &str) -> Vec<String> {
        self.write(command).await;
        self.response().await
    }

    async fn send_each_and_get_ok(&mut self, commands: &str) {
        for command in commands.lines() {
            let response = self.send(command).await;
            assert_eq!(response.last().unwrap(), "OK", "{command}: {response:?}");
        }
    }

    async fn asking(
        &mut self,
        command: &str,
        page: &mut PageOfDev,
        reply: PageReply,
    ) -> (Question, Vec<String>) {
        self.write(command).await;
        let question = page.answer(reply).await;
        (question, self.response().await)
    }

    async fn says_bye_and_nothing_after(mut self) {
        assert_eq!(self.send("BYE").await, ["OK closing connection"]);
        assert_eq!(self.responses.next_line().await.unwrap(), None);
        assert!(self.pinentry.wait().await.unwrap().success());
    }
}

fn typed(passphrase: &str) -> PageReply {
    PageReply::Passphrase(Passphrase(passphrase.into()))
}

#[tokio::test]
async fn the_opening_of_gnupg_2_4_9_gets_ok_to_every_line_and_getpin_the_typed_passphrase() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let mut page = PageOfDev::open(&ai_dev);
    let mut agent = ScriptedAgent::start(&ai_dev).await;

    agent.send_each_and_get_ok(OPENING_OF_GNUPG_2_4_9).await;
    let (question, response) = agent
        .asking("GETPIN", &mut page, typed("correct horse%battery"))
        .await;

    assert_eq!(
        question,
        Question {
            text: DESCRIPTION.into(),
            asks: Asks::Passphrase {
                prompt: "Passphrase".into(),
                error: None
            }
        }
    );
    assert_eq!(response, ["D correct horse%25battery", "OK"]);
    agent.says_bye_and_nothing_after().await;
}

#[tokio::test]
async fn getinfo_answers_what_gpg_agent_asks_at_the_opening() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let mut agent = ScriptedAgent::start(&ai_dev).await;
    let (user, group) = unsafe { (libc::geteuid(), libc::getegid()) };
    let pid = agent.pinentry.id().unwrap();

    assert_eq!(agent.send("GETINFO flavor").await, ["D ai-dev", "OK"]);
    assert_eq!(
        agent.send("GETINFO version").await,
        [&format!("D {}", env!("CARGO_PKG_VERSION")), "OK"]
    );
    assert_eq!(
        agent.send("GETINFO ttyinfo").await,
        [&format!("D - - - - {user}/{group} -"), "OK"]
    );
    assert_eq!(agent.send("GETINFO pid").await, [&format!("D {pid}"), "OK"]);
    agent.says_bye_and_nothing_after().await;
}

#[tokio::test]
async fn the_environment_of_a_running_pinentry_cannot_be_read_by_its_own_user() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let agent = ScriptedAgent::start(&ai_dev).await;

    let read = std::fs::read(format!("/proc/{}/environ", agent.pinentry.id().unwrap()));

    assert_eq!(
        read.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
}

#[tokio::test]
async fn what_gpg_agent_sends_for_a_new_passphrase_is_taken_and_any_other_command_is_not() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let mut agent = ScriptedAgent::start(&ai_dev).await;

    agent
        .send_each_and_get_ok(
            "SETTITLE New key\nSETREPEAT Repeat:\nSETREPEATERROR does not match\nSETREPEATOK match\n\
             SETQUALITYBAR Quality:\nSETQUALITYBAR_TT how good\nSETGENPIN Suggest\nSETGENPIN_TT a random one\n\
             SETTIMEOUT 60\nCLEARPASSPHRASE n/01\nNOP",
        )
        .await;

    assert_eq!(
        agent.send("GETWHATEVER").await,
        ["ERR 536871187 Unknown IPC command"]
    );
    agent.says_bye_and_nothing_after().await;
}

#[tokio::test]
async fn a_prompt_that_opens_with_reset_asks_with_an_empty_text() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let mut page = PageOfDev::open(&ai_dev);
    let mut agent = ScriptedAgent::start(&ai_dev).await;

    agent
        .send_each_and_get_ok("SETDESC the prompt before\nRESET\nSETPROMPT PIN:")
        .await;
    let (question, response) = agent.asking("GETPIN", &mut page, typed("1234")).await;

    assert_eq!(question.text, "");
    assert_eq!(response, ["D 1234", "OK"]);
    agent.says_bye_and_nothing_after().await;
}

#[tokio::test]
async fn an_error_shows_on_the_next_bar_only() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let mut page = PageOfDev::open(&ai_dev);
    let mut agent = ScriptedAgent::start(&ai_dev).await;
    let error_of = |question: Question| match question.asks {
        Asks::Passphrase { error, .. } => error,
        other => panic!("not a passphrase: {other:?}"),
    };

    agent
        .send_each_and_get_ok("SETERROR Bad Passphrase (try 2 of 3)")
        .await;
    let (second_try, _) = agent.asking("GETPIN", &mut page, typed("wrong")).await;
    let (third_try, _) = agent.asking("GETPIN", &mut page, typed("right")).await;

    assert_eq!(
        error_of(second_try).as_deref(),
        Some("Bad Passphrase (try 2 of 3)")
    );
    assert_eq!(error_of(third_try), None);
    agent.says_bye_and_nothing_after().await;
}

#[tokio::test]
async fn a_dismissed_getpin_ends_as_cancelled() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let mut page = PageOfDev::open(&ai_dev);
    let mut agent = ScriptedAgent::start(&ai_dev).await;

    let (_, response) = agent
        .asking("GETPIN", &mut page, PageReply::Dismissed)
        .await;

    assert_eq!(response, ["ERR 83886179 Operation cancelled"]);
    agent.says_bye_and_nothing_after().await;
}

#[tokio::test]
async fn confirm_shows_gpgs_labels_and_each_button_has_its_answer() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let mut page = PageOfDev::open(&ai_dev);
    let mut agent = ScriptedAgent::start(&ai_dev).await;
    agent
        .send_each_and_get_ok("SETDESC Delete the key?%0AReally?\nSETOK _Delete key\nSETNOTOK _No")
        .await;

    let (question, yes) = agent.asking("CONFIRM", &mut page, PageReply::Yes).await;
    let (_, no) = agent.asking("CONFIRM", &mut page, PageReply::No).await;
    let (_, cancelled) = agent
        .asking("CONFIRM", &mut page, PageReply::Dismissed)
        .await;

    assert_eq!(
        question,
        Question {
            text: "Delete the key?\nReally?".into(),
            asks: Asks::YesOrNo {
                passkey: false,
                labels: Some(Labels {
                    ok: "Delete key".into(),
                    not_ok: Some("No".into()),
                    cancel: "Cancel".into(),
                })
            }
        }
    );
    assert_eq!(yes, ["OK"]);
    assert_eq!(no, ["ERR 83886194 Not confirmed"]);
    assert_eq!(cancelled, ["ERR 83886179 Operation cancelled"]);
    agent.says_bye_and_nothing_after().await;
}

#[tokio::test]
async fn a_message_and_a_one_button_confirm_are_notices() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let mut page = PageOfDev::open(&ai_dev);
    let mut agent = ScriptedAgent::start(&ai_dev).await;
    agent
        .send_each_and_get_ok("SETDESC The card was removed.")
        .await;

    for command in ["MESSAGE", "CONFIRM --one-button"] {
        let (question, response) = agent.asking(command, &mut page, PageReply::Yes).await;

        assert_eq!(question, Question::notice("The card was removed.", "OK"));
        assert_eq!(response, ["OK"]);
    }
    agent.says_bye_and_nothing_after().await;
}

#[tokio::test]
async fn a_second_prompt_while_one_waits_gets_a_general_error() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let mut page = PageOfDev::open(&ai_dev);
    let mut first = ScriptedAgent::start(&ai_dev).await;
    let mut second = ScriptedAgent::start(&ai_dev).await;
    first.write("GETPIN").await;
    let PageRequest::Ask { .. } = page.next_request().await else {
        panic!("the page was not asked");
    };

    let response = second.send("GETPIN").await;

    assert_eq!(response, ["ERR 83886081 General error"]);
    let mut reasons = second.pinentry.stderr.take().unwrap();
    second.says_bye_and_nothing_after().await;
    let mut reason = String::new();
    reasons.read_to_string(&mut reason).await.unwrap();
    assert_eq!(
        reason,
        "ai-dev pinentry: another question is waiting for its answer\n"
    );
}

#[tokio::test]
async fn sigint_to_the_pinentry_takes_the_bar_away() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let mut page = PageOfDev::open(&ai_dev);
    let mut agent = ScriptedAgent::start(&ai_dev).await;
    agent.write("GETPIN").await;
    let PageRequest::Ask { id, .. } = page.next_request().await else {
        panic!("the page was not asked");
    };

    let pid = agent.pinentry.id().unwrap() as i32;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGINT) }, 0);

    let PageRequest::Withdraw { id: withdrawn } = page.next_request().await else {
        panic!("the bar stayed");
    };
    assert_eq!(withdrawn, id);
    assert!(!ai_dev.core.a_question_waits_in("dev"));
}

fn fake_program(folder: &Path, name: &str) -> PathBuf {
    let program = folder.join(name);
    let sh = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|folder| folder.join("sh"))
        .find(|sh| sh.exists())
        .unwrap();
    std::fs::write(
        &program,
        format!("#!{}\necho \"{name}: $*\"\n", sh.display()),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    program
}

async fn pinentry_with_a_stock_one(data_dir: &Path, session: &str) -> Output {
    let programs = tempfile::tempdir().unwrap();
    let stock = fake_program(programs.path(), "stock");
    let run = pinentry(data_dir, session)
        .arg("--otherwise")
        .arg(stock)
        .args(["--display", ":0"])
        .stdin(Stdio::null())
        .output();
    tokio::time::timeout(WAIT, run).await.unwrap().unwrap()
}

fn assert_only_the_stock_pinentry_wrote(output: &Output) {
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "stock: --display :0\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    assert!(output.status.success());
}

#[tokio::test]
async fn with_no_terminal_page_open_the_stock_pinentry_runs_with_the_same_arguments() {
    let ai_dev = ai_dev_with_the_session_dev().await;

    let output = pinentry_with_a_stock_one(ai_dev.dir.path(), "dev").await;

    assert_only_the_stock_pinentry_wrote(&output);
}

#[tokio::test]
async fn with_a_terminal_page_open_the_stock_pinentry_does_not_run() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let _page = PageOfDev::open(&ai_dev);

    let output = pinentry_with_a_stock_one(ai_dev.dir.path(), "dev").await;

    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "OK Pleased to meet you\n"
    );
}

#[tokio::test]
async fn with_ai_dev_not_running_the_stock_pinentry_runs() {
    let nothing_listens = tempfile::tempdir().unwrap();

    let output = pinentry_with_a_stock_one(nothing_listens.path(), "dev").await;

    assert_only_the_stock_pinentry_wrote(&output);
}

#[tokio::test]
async fn with_a_session_ai_dev_does_not_know_the_stock_pinentry_runs() {
    let ai_dev = ai_dev_with_the_session_dev().await;
    let _page = PageOfDev::open(&ai_dev);

    let output = pinentry_with_a_stock_one(ai_dev.dir.path(), "nowhere").await;

    assert_only_the_stock_pinentry_wrote(&output);
}

#[tokio::test]
async fn with_an_ai_dev_that_never_answers_the_stock_pinentry_runs() {
    let dir = tempfile::tempdir().unwrap();
    let _silent = page_asks::listen(&page_asks::socket_path(dir.path())).unwrap();

    let output = pinentry_with_a_stock_one(dir.path(), "dev").await;

    assert_only_the_stock_pinentry_wrote(&output);
}

async fn routed(environment: &[(&str, &str)]) -> String {
    let programs = tempfile::tempdir().unwrap();
    let ai_dev = fake_program(programs.path(), "ai-dev");
    let stock = fake_program(programs.path(), "stock");
    let output = Command::new("sh")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("nix/pinentry-route.sh"))
        .args([&ai_dev, &stock])
        .args(["--display", ":0"])
        .env_remove("INSIDE_EMACS")
        .env_remove("PINENTRY_USER_DATA")
        .envs(environment.iter().copied())
        .output()
        .await
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    String::from_utf8(output.stdout)
        .unwrap()
        .replace(&stock.display().to_string(), "<stock>")
}

#[tokio::test]
async fn the_route_runs_the_stock_pinentry_for_emacs_and_outside_a_session() {
    for environment in [
        &[
            ("INSIDE_EMACS", "30.1,epg"),
            ("PINENTRY_USER_DATA", "ai-dev:dev"),
        ][..],
        &[],
        &[("PINENTRY_USER_DATA", "")],
        &[("PINENTRY_USER_DATA", "other")],
    ] {
        assert_eq!(
            routed(environment).await,
            "stock: --display :0\n",
            "{environment:?}"
        );
    }
}

#[tokio::test]
async fn the_route_runs_ai_dev_for_a_call_from_a_session() {
    assert_eq!(
        routed(&[("PINENTRY_USER_DATA", "ai-dev:dev")]).await,
        "ai-dev: pinentry --otherwise <stock> --display :0\n"
    );
}
