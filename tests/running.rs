use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ai_dev::core::Core;
use ai_dev::model::*;
use tempfile::TempDir;

struct Harness {
    dir: TempDir,
    core: Arc<Core>,
    socket: String,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::process::Command::new("tmux")
            .args(["-L", &self.socket, "kill-server"])
            .output();
    }
}

async fn harness_with_bash_session() -> Harness {
    harness_with(|_| Session::from_preset("sh", Preset::Bash, "bash --norc", &[])).await
}

async fn harness_with(session: impl FnOnce(&Path) -> Session) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let socket = format!("aidev-test-{}", short_id());
    let core = Core::open(dir.path(), "http://localhost:7471", &socket).unwrap();
    let mut def = session(dir.path());
    def.settings.profile = Some("nb".into());
    def.settings.block_timeout_secs = Some(20);
    core.save_session(def).unwrap();
    core.start_session("sh").await.unwrap();
    Harness { dir, core, socket }
}

fn propose(core: &Arc<Core>, code: &str) -> Block {
    let name = format!("block-{}", short_id());
    core.propose_block(
        "sh",
        code,
        "agent-a",
        &ai_dev::core::Explanation {
            name: &name,
            description: "Runs the code.",
            why: "to test it",
        },
    )
    .unwrap()
}

async fn run_block(core: &Arc<Core>, code: &str) -> Block {
    let block = propose(core, code);
    core.approve_run(&block.id, None, None).unwrap();
    block
}

async fn wait_for(core: &Core, id: &str, wanted: BlockState) -> Block {
    for _ in 0..200 {
        let block = core.block(id).unwrap();
        if block.state == wanted {
            return block;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("block {id} never reached {wanted:?}: {:?}", core.block(id));
}

impl Harness {
    fn tmux(&self, args: &[&str]) -> String {
        let output = std::process::Command::new("tmux")
            .args(["-L", &self.socket])
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    async fn wait_for_the_screen_to_show(&self, text: &str) {
        for _ in 0..200 {
            if self
                .tmux(&["capture-pane", "-p", "-t", "=sh:"])
                .contains(text)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!(
            "the screen never showed {text:?}: {}",
            self.tmux(&["capture-pane", "-p", "-t", "=sh:"])
        );
    }

    fn type_on_a_terminal_page(&self, keys: &str) {
        let page = self.core.open_terminal_page("sh");
        self.core.terminal_page_typed(page.id);
        self.core.terminal_page_sent_keys(page.id, keys.as_bytes());
        self.tmux(&["send-keys", "-l", "-t", "=sh:", keys.trim_end_matches('\r')]);
        if keys.ends_with('\r') {
            self.tmux(&["send-keys", "-t", "=sh:", "Enter"]);
        }
        self.core.close_terminal_page(page.id);
    }
}

fn has_line(output: &str, wanted: &str) -> bool {
    output.lines().any(|line| line == wanted)
}

const ASKS_FOR_A_PASSPHRASE: &str = "printf 'passphrase: '; read -rs answer; echo; echo \"got ${#answer} characters\"\necho second-line-ran";

#[tokio::test]
async fn a_prompt_answered_in_the_terminal_lets_the_block_finish() {
    let h = harness_with_bash_session().await;
    let block = run_block(&h.core, ASKS_FOR_A_PASSPHRASE).await;
    h.wait_for_the_screen_to_show("passphrase:").await;

    h.type_on_a_terminal_page("hunter2hunter2\r");
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    let output = done.output.unwrap();
    assert!(has_line(&output, "got 14 characters"), "{output}");
    assert!(has_line(&output, "second-line-ran"), "{output}");
    assert!(done.typed_into);
}

#[tokio::test]
async fn a_silent_answer_reaches_no_file_under_the_data_directory() {
    let h = harness_with_bash_session().await;
    let block = run_block(&h.core, ASKS_FOR_A_PASSPHRASE).await;
    h.wait_for_the_screen_to_show("passphrase:").await;
    h.type_on_a_terminal_page("tr0ub4dor-and-3\r");
    wait_for(&h.core, &block.id, BlockState::Finished).await;

    let found = std::process::Command::new("grep")
        .args(["-rl", "tr0ub4dor-and-3"])
        .arg(h.dir.path())
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&found.stdout), "");
}

#[tokio::test]
async fn keys_a_page_sends_without_a_keypress_are_not_typing() {
    let h = harness_with_bash_session().await;
    let block = run_block(&h.core, "sleep 1").await;
    wait_for(&h.core, &block.id, BlockState::Running).await;

    let page = h.core.open_terminal_page("sh");
    h.core.terminal_page_sent_keys(page.id, b"\x1b[?1;2c");
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(!done.typed_into);
}

#[tokio::test]
async fn typing_into_a_block_holds_back_its_one_click_release() {
    let h = harness_with_bash_session().await;
    let block = h
        .core
        .propose_block(
            "sh",
            ASKS_FOR_A_PASSPHRASE,
            "agent-a",
            &ai_dev::core::Explanation {
                name: "input",
                description: "Ask for input",
                why: "Test typing",
            },
        )
        .unwrap();
    h.core
        .approve_run_and_release(&block.id, None, None)
        .unwrap();
    h.wait_for_the_screen_to_show("passphrase:").await;

    h.type_on_a_terminal_page("hunter2hunter2\r");
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert_eq!(done.read, ReadDecision::Undecided);
    assert!(done.typed_into);
}

#[tokio::test]
async fn a_block_nobody_typed_into_keeps_its_one_click_release() {
    let h = harness_with_bash_session().await;
    let block = h
        .core
        .propose_block(
            "sh",
            "echo checks-passed",
            "agent-a",
            &ai_dev::core::Explanation {
                name: "check",
                description: "Check",
                why: "Test release",
            },
        )
        .unwrap();
    h.core
        .approve_run_and_release(&block.id, None, None)
        .unwrap();

    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert_eq!(done.read, ReadDecision::Released);
    assert!(!done.typed_into);
}

#[tokio::test]
async fn a_block_remembers_the_columns_it_ran_in() {
    let h = harness_with_bash_session().await;
    h.tmux(&["resize-window", "-t", "=sh:", "-x", "44", "-y", "20"]);
    let block = run_block(&h.core, "echo narrow").await;

    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert_eq!(done.columns, Some(44));
}

const FAKE_PSQL: &str = r#"$| = 1;
print "db=> ";
while (my $line = <STDIN>) {
    if ($line =~ /^\\prompt '([^']*)'/) { print $1; <STDIN>; }
    elsif ($line =~ /SELECT '([^']*)' \|\| '([^']*)'/) { print "$1$2\n"; }
    elsif ($line =~ /^\\echo (.*)/) { print "$1\n"; }
    print "db=> ";
}
"#;

async fn harness_with_a_fake_psql_session() -> Harness {
    harness_with(|dir| {
        let script = dir.join("fake-psql.pl");
        std::fs::write(&script, FAKE_PSQL).unwrap();
        Session::from_preset(
            "sh",
            Preset::Psql,
            &format!("perl '{}'", script.display()),
            &[],
        )
    })
    .await
}

#[tokio::test]
async fn enter_at_a_psql_prompt_types_the_end_marker_again() {
    let h = harness_with_a_fake_psql_session().await;
    let block = run_block(&h.core, "\\prompt 'name: ' who").await;
    h.wait_for_the_screen_to_show("name: ").await;
    let started = std::time::Instant::now();

    h.type_on_a_terminal_page("ada\r");
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(done.typed_into);
}

#[tokio::test]
async fn interrupt_is_refused_for_a_block_that_is_not_running() {
    let h = harness_with_bash_session().await;
    let block = propose(&h.core, "echo hi");
    assert!(h.core.interrupt_block(&block.id).await.is_err());
}

#[tokio::test]
async fn interrupt_ends_a_block_waiting_at_a_prompt() {
    let h = harness_with_bash_session().await;
    let block = run_block(&h.core, ASKS_FOR_A_PASSPHRASE).await;
    h.wait_for_the_screen_to_show("passphrase:").await;

    h.core.interrupt_the_block_running_in("sh").await.unwrap();

    wait_for(&h.core, &block.id, BlockState::Finished).await;
}

#[tokio::test]
async fn block_text_and_secret_values_appear_in_no_process_argument_list() {
    let h = harness_with_bash_session().await;
    h.core
        .set_variable(
            ai_dev::core::VariableScope::Profile("nb".into()),
            "pw",
            "needle-secret-value",
            true,
        )
        .unwrap();
    run_block(&h.core, "echo needle-block-text {{pw}}; sleep 4").await;
    h.wait_for_the_screen_to_show("needle-block-text").await;

    let arguments = std::process::Command::new("ps")
        .args(["-eo", "args"])
        .output()
        .unwrap();
    let arguments = String::from_utf8_lossy(&arguments.stdout);
    let tmux_lines: Vec<&str> = arguments
        .lines()
        .filter(|line| line.contains("tmux"))
        .collect();
    assert!(
        !tmux_lines
            .iter()
            .any(|line| line.contains("needle-secret-value")),
        "{tmux_lines:?}"
    );
    assert!(
        !tmux_lines
            .iter()
            .any(|line| line.contains("needle-block-text")),
        "{tmux_lines:?}"
    );
}

#[tokio::test]
async fn a_syntax_error_ends_the_block() {
    let h = harness_with_bash_session().await;
    let block = run_block(&h.core, "echo one\nfi\necho two").await;

    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    let output = done.output.unwrap();
    assert!(has_line(&output, "one"), "{output}");
    assert!(!has_line(&output, "two"), "{output}");
}

#[tokio::test]
async fn the_output_of_a_bash_block_holds_no_echo() {
    let h = harness_with_bash_session().await;
    let block = run_block(&h.core, "echo checks-passed").await;

    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert_eq!(done.output.unwrap().trim(), "checks-passed");
}

#[tokio::test]
async fn a_full_screen_prompt_leaves_one_notice_in_the_output() {
    let h = harness_with_bash_session().await;
    let block = run_block(
        &h.core,
        r#"printf '\033[?1049h\033[5;10H┌──────────────┐\033[6;10H│ Passphrase:  │'; read -rs answer; printf '\033[?1049l'; echo "got ${#answer} characters""#,
    )
    .await;
    h.wait_for_the_screen_to_show("Passphrase:").await;

    h.type_on_a_terminal_page("hunter2hunter2\r");
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert_eq!(
        done.output.unwrap(),
        "‹full-screen program, screen not kept›\ngot 14 characters"
    );
}

const CATCHES_CTRL_C_AND_EXITS: &str =
    r#"perl -e '$| = 1; $SIG{INT} = sub { print "caught\n"; exit 0 }; print "up\n"; sleep 100'"#;

#[tokio::test]
async fn interrupt_drops_the_lines_after_a_program_that_catches_ctrl_c() {
    let h = harness_with_bash_session().await;
    let block = run_block(
        &h.core,
        &format!("{CATCHES_CTRL_C_AND_EXITS}\necho after-interrupt"),
    )
    .await;
    h.wait_for_the_screen_to_show("up").await;

    h.core.interrupt_block(&block.id).await.unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    let output = done.output.unwrap();
    assert!(has_line(&output, "caught"), "{output}");
    assert!(!output.contains("after-interrupt"), "{output}");
}

#[tokio::test]
async fn interrupt_drops_the_rest_of_the_line_the_program_is_on() {
    let h = harness_with_bash_session().await;
    let block = run_block(
        &h.core,
        &format!("{CATCHES_CTRL_C_AND_EXITS}; echo same-line-after"),
    )
    .await;
    h.wait_for_the_screen_to_show("up").await;

    h.core.interrupt_block(&block.id).await.unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    let output = done.output.unwrap();
    assert!(has_line(&output, "caught"), "{output}");
    assert!(!output.contains("same-line-after"), "{output}");
}

#[tokio::test]
async fn interrupt_drops_the_lines_after_a_program_that_ctrl_c_kills() {
    let h = harness_with_bash_session().await;
    let block = run_block(&h.core, "echo started; sleep 100\necho after-interrupt").await;
    h.wait_for_the_screen_to_show("started").await;

    h.core.interrupt_block(&block.id).await.unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    let output = done.output.unwrap();
    assert!(!output.contains("after-interrupt"), "{output}");
}

#[tokio::test]
async fn the_block_after_an_interrupted_one_runs_whole() {
    let h = harness_with_bash_session().await;
    let interrupted = run_block(&h.core, "echo started; sleep 100").await;
    h.wait_for_the_screen_to_show("started").await;
    h.core.interrupt_block(&interrupted.id).await.unwrap();
    wait_for(&h.core, &interrupted.id, BlockState::Finished).await;

    let next = run_block(&h.core, "echo first\necho second").await;
    let done = wait_for(&h.core, &next.id, BlockState::Finished).await;

    assert_eq!(done.output.unwrap().trim(), "first\nsecond");
}

#[tokio::test]
async fn read_is_refused_on_a_running_block() {
    let h = harness_with_bash_session().await;
    let block = run_block(&h.core, "echo started; sleep 3").await;
    h.wait_for_the_screen_to_show("started").await;

    assert!(
        h.core
            .decide_read(&block.id, ReadDecision::Released)
            .is_err()
    );
}
