use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ai_dev::core::{Core, Explanation, Starts};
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

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let socket = format!("aidev-test-{}", short_id());
    let core = Core::open(dir.path(), "http://localhost:7471", &socket).unwrap();
    Harness { dir, core, socket }
}

async fn bash_session(core: &Arc<Core>, name: &str) {
    bash_session_with_block_limit(core, name, Some(20)).await;
}

async fn bash_session_with_block_limit(
    core: &Arc<Core>,
    name: &str,
    block_timeout_secs: Option<u64>,
) {
    let mut def = Session::from_preset(name, Preset::Bash, "bash --norc", &[]);
    def.def.block_timeout_secs = block_timeout_secs;
    core.save_session(def).unwrap();
    core.start_session(name).await.unwrap();
}

fn explained(why: &str) -> Explanation<'_> {
    Explanation {
        name: "a-block",
        description: "Does a thing.",
        why,
    }
}

fn propose_in(core: &Arc<Core>, session: &str, code: &str) -> Block {
    let name = format!("block-{}", short_id());
    core.propose_block(
        session,
        code,
        "agent-a",
        &Explanation {
            name: &name,
            description: "Runs the code.",
            why: "to test it",
        },
    )
    .unwrap()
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

#[tokio::test]
async fn bash_block_returns_its_full_output_without_the_marker() {
    let h = harness();
    bash_session(&h.core, "sh").await;

    let block = propose_in(&h.core, "sh", "echo hello\nseq 1 300");
    h.core.approve_run(&block.id, None, None).unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    let output = done.output.unwrap();
    assert!(output.contains("hello"));
    assert!(output.contains("\n300"));
    assert!(!output.contains("AIDEV_"));
}

#[tokio::test]
async fn a_line_ending_in_a_semicolon_reaches_the_session_as_written() {
    let h = harness();
    bash_session(&h.core, "sh").await;

    let block = propose_in(&h.core, "sh", "echo semi \\;");
    h.core.approve_run(&block.id, None, None).unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert_eq!(done.output.unwrap().trim(), "semi ;");
}

#[tokio::test]
async fn agent_block_waits_for_the_run_click_and_output_for_the_release() {
    let h = harness();
    bash_session(&h.core, "sh").await;

    let block = h
        .core
        .propose_block("sh", "echo proposed", "agent-a", &explained("why"))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let waiting = h.core.block(&block.id).unwrap();
    assert_eq!(waiting.state, BlockState::Pending);
    assert!(waiting.output.is_none());

    h.core.approve_run(&block.id, None, None).unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;
    assert_eq!(done.read, ReadDecision::Undecided);

    h.core
        .decide_read(&block.id, ReadDecision::Released)
        .unwrap();
    assert_eq!(
        h.core.block(&block.id).unwrap().read,
        ReadDecision::Released
    );
}

#[tokio::test]
async fn auto_policies_run_and_release_without_a_click_for_agents() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let mut def = h.core.session("sh").unwrap();
    def.settings.run_policy = Policy::Auto;
    def.settings.read_policy = Policy::Auto;
    h.core.save_session(def).unwrap();

    let block = h
        .core
        .propose_block("sh", "echo automatic", "agent-a", &explained("why"))
        .unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(done.output.unwrap().contains("automatic"));
    assert_eq!(done.read, ReadDecision::Released);
}

#[tokio::test]
async fn a_failed_agent_block_is_released_under_an_auto_read_policy() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let mut def = h.core.session("sh").unwrap();
    def.settings.run_policy = Policy::Auto;
    def.settings.read_policy = Policy::Auto;
    h.core.save_session(def).unwrap();

    let block = h
        .core
        .propose_block("sh", "echo {{undefined}}", "agent-a", &explained("why"))
        .unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Failed).await;

    assert_eq!(done.read, ReadDecision::Released);
}

#[tokio::test]
async fn edited_code_runs_and_keeps_the_proposal_and_note() {
    let h = harness();
    bash_session(&h.core, "sh").await;

    let block = h
        .core
        .propose_block("sh", "echo original", "agent-a", &explained("why"))
        .unwrap();
    h.core
        .approve_run(
            &block.id,
            Some("echo edited".into()),
            Some("use this".into()),
        )
        .unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(done.output.unwrap().contains("edited"));
    assert_eq!(done.proposed_code.as_deref(), Some("echo original"));
    assert_eq!(done.note.as_deref(), Some("use this"));
}

#[tokio::test]
async fn secret_values_are_filled_at_run_time_and_masked_everywhere() {
    let h = harness();
    h.core.create_profile("prod").unwrap();
    h.core
        .set_variable(
            ai_dev::core::VariableScope::Profile("prod".into()),
            "pw",
            "s3cr3t-value",
            true,
        )
        .unwrap();
    bash_session(&h.core, "sh").await;
    set_profile(&h.core, "prod");

    let block = h
        .core
        .propose_block("sh", "echo {{pw}}", "agent-a", &explained("why"))
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    let output = done.output.unwrap();
    assert!(output.contains("***"));
    assert!(!output.contains("s3cr3t-value"));
    let saved = std::fs::read_to_string(h.dir.path().join("one-off.json")).unwrap();
    assert!(!saved.contains("s3cr3t-value"));
    assert!(saved.contains("{{pw}}"));
}

#[tokio::test]
async fn unknown_variable_fails_the_block_without_typing_anything() {
    let h = harness();
    bash_session(&h.core, "sh").await;

    let block = propose_in(&h.core, "sh", "echo {{missing}}");
    h.core.approve_run(&block.id, None, None).unwrap();
    let failed = wait_for(&h.core, &block.id, BlockState::Failed).await;

    assert!(failed.output.unwrap().contains("missing"));
}

#[tokio::test]
async fn two_blocks_share_one_session_and_keep_their_outputs_apart() {
    let h = harness();
    bash_session(&h.core, "sh").await;

    let first = propose_in(&h.core, "sh", "sleep 1; echo first-output");
    let second = propose_in(&h.core, "sh", "echo second-output");
    h.core.approve_run(&first.id, None, None).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    h.core.approve_run(&second.id, None, None).unwrap();

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(h.core.block(&second.id).unwrap().state, BlockState::Queued);

    let first_done = wait_for(&h.core, &first.id, BlockState::Finished).await;
    let second_done = wait_for(&h.core, &second.id, BlockState::Finished).await;
    let (first_out, second_out) = (first_done.output.unwrap(), second_done.output.unwrap());
    assert!(first_out.contains("first-output") && !first_out.contains("second-output"));
    assert!(second_out.contains("second-output") && !second_out.contains("first-output"));
}

#[tokio::test]
async fn a_session_idle_past_its_timeout_is_stopped() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let mut def = h.core.session("sh").unwrap();
    def.settings.idle_timeout_secs = 1;
    h.core.save_session(def).unwrap();
    assert!(h.core.is_running("sh").await);

    tokio::time::sleep(Duration::from_millis(1500)).await;
    h.core.reap_idle_sessions().await;

    assert!(!h.core.is_running("sh").await);
}

#[tokio::test]
async fn stopping_a_session_leaves_one_whose_name_extends_it() {
    let h = harness();
    bash_session(&h.core, "db").await;
    bash_session(&h.core, "db2").await;

    h.core.stop_session("db").await;

    assert!(!h.core.is_running("db").await);
    assert!(h.core.is_running("db2").await);
}

#[tokio::test]
async fn unedited_multiline_code_from_a_browser_form_is_not_an_edit() {
    let h = harness();
    bash_session(&h.core, "sh").await;

    let block = h
        .core
        .propose_block("sh", "echo a\necho b", "agent-a", &explained("why"))
        .unwrap();
    h.core
        .approve_run(&block.id, Some("echo a\r\necho b".into()), None)
        .unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(done.proposed_code.is_none());
}

#[tokio::test]
async fn a_session_still_alive_after_a_restart_is_adopted_not_restarted() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let reopened = Core::open(h.dir.path(), "http://localhost:7471", &h.socket).unwrap();

    reopened.start_session("sh").await.unwrap();
    let block = propose_in(&reopened, "sh", "echo adopted");
    reopened.approve_run(&block.id, None, None).unwrap();
    let done = wait_for(&reopened, &block.id, BlockState::Finished).await;

    assert!(done.output.unwrap().contains("adopted"));
}

#[tokio::test]
async fn a_corrupt_state_file_is_reported_not_replaced_by_an_empty_one() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("state.json"), "{ truncated").unwrap();

    let error = Core::open(dir.path(), "http://localhost:7471", "aidev-test-corrupt")
        .err()
        .unwrap();

    assert!(error.contains("corrupt"));
}

#[tokio::test]
async fn failed_setup_command_stops_the_session() {
    let h = harness();
    let def = Session::from_preset(
        "sh",
        Preset::Bash,
        "bash --norc",
        &["echo {{nope}}".to_string()],
    );
    h.core.save_session(def).unwrap();

    assert!(h.core.start_session("sh").await.is_err());
    assert!(!h.core.is_running("sh").await);
}

#[tokio::test]
async fn a_bash_session_starts_in_a_login_shell() {
    let h = harness();
    h.core
        .save_session(Session::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
    h.core.start_session("sh").await.unwrap();

    let block = propose_in(&h.core, "sh", "shopt login_shell");
    h.core.approve_run(&block.id, None, None).unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    let output = done.output.unwrap();
    assert!(
        output.contains("login_shell") && output.contains("on"),
        "{output:?}"
    );
}

async fn stopped_bash_session(core: &Arc<Core>, name: &str) {
    bash_session(core, name).await;
    core.stop_session(name).await;
}

#[tokio::test]
async fn run_on_a_stopped_session_leaves_the_block_proposed() {
    let h = harness();
    stopped_bash_session(&h.core, "sh").await;
    let block = h
        .core
        .propose_block("sh", "echo hi", "agent-a", &explained("why"))
        .unwrap();

    h.core
        .approve_run(
            &block.id,
            Some("echo edited".into()),
            Some("use this".into()),
        )
        .unwrap();
    let after = wait_for_stopped_line(&h.core, &block.id).await;

    assert_eq!(after.state, BlockState::Pending);
    assert_eq!(after.code, "echo edited");
    assert_eq!(after.note.as_deref(), Some("use this"));
    assert!(after.output.is_none());
}

async fn wait_for_stopped_line(core: &Core, id: &str) -> Block {
    for _ in 0..200 {
        let block = core.block(id).unwrap();
        if block.session_stopped {
            return block;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!(
        "block {id} never showed the stopped session: {:?}",
        core.block(id)
    );
}

#[tokio::test]
async fn start_and_run_starts_the_session_and_finishes_the_block() {
    let h = harness();
    stopped_bash_session(&h.core, "sh").await;
    let block = propose_in(&h.core, "sh", "echo started-for-you");
    h.core.approve_run(&block.id, None, None).unwrap();
    wait_for_stopped_line(&h.core, &block.id).await;

    h.core.start_and_run(&block.id).await.unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(done.output.unwrap().contains("started-for-you"));
    assert!(!done.session_stopped);
}

#[tokio::test]
async fn a_failed_block_run_again_finishes_with_new_output_in_the_same_block() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let block = propose_in(&h.core, "sh", "echo {{later}}-second-time");
    h.core.approve_run(&block.id, None, None).unwrap();
    wait_for(&h.core, &block.id, BlockState::Failed).await;
    set_profile(&h.core, "nb");
    let scope = ai_dev::core::VariableScope::Profile("nb".into());
    h.core.set_variable(scope, "later", "now", false).unwrap();

    h.core.rerun_block(&block.id).unwrap();
    let again = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(again.output.unwrap().contains("now-second-time"));
    assert_eq!(h.core.one_off_blocks_oldest_first().len(), 1);
}

#[tokio::test]
async fn run_again_on_an_agents_block_waits_for_read_approval_again() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .propose_block("sh", "echo one", "agent-a", &explained("why"))
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    wait_for(&h.core, &block.id, BlockState::Finished).await;
    h.core
        .decide_read(&block.id, ReadDecision::Released)
        .unwrap();

    h.core.rerun_block(&block.id).unwrap();
    let again = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert_eq!(again.read, ReadDecision::Undecided);
}

#[tokio::test]
async fn run_and_release_lets_the_agent_read_without_a_release_click() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .propose_block("sh", "echo one-click", "agent-a", &explained("why"))
        .unwrap();

    h.core
        .approve_run_and_release(&block.id, None, None)
        .unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(done.output.unwrap().contains("one-click"));
    assert_eq!(done.read, ReadDecision::Released);
}

#[tokio::test]
async fn holding_the_read_while_running_leaves_the_output_waiting_for_a_release() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .propose_block("sh", "sleep 2; echo held", "agent-a", &explained("why"))
        .unwrap();
    h.core
        .approve_run_and_release(&block.id, None, None)
        .unwrap();
    wait_for(&h.core, &block.id, BlockState::Running).await;

    h.core.hold_read(&block.id).unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(done.output.unwrap().contains("held"));
    assert_eq!(done.read, ReadDecision::Undecided);
}

#[tokio::test]
async fn holding_the_read_of_a_finished_block_is_refused() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .propose_block("sh", "echo one", "agent-a", &explained("why"))
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(h.core.hold_read(&block.id).is_err());
}

#[tokio::test]
async fn a_failing_block_run_and_released_is_released() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .propose_block("sh", "echo {{undefined}}", "agent-a", &explained("why"))
        .unwrap();

    h.core
        .approve_run_and_release(&block.id, None, None)
        .unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Failed).await;

    assert_eq!(done.read, ReadDecision::Released);
}

#[tokio::test]
async fn start_and_run_keeps_the_release_of_the_first_click() {
    let h = harness();
    stopped_bash_session(&h.core, "sh").await;
    let block = h
        .core
        .propose_block("sh", "echo after-start", "agent-a", &explained("why"))
        .unwrap();
    h.core
        .approve_run_and_release(&block.id, None, None)
        .unwrap();
    wait_for_stopped_line(&h.core, &block.id).await;

    h.core.start_and_run(&block.id).await.unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(done.output.unwrap().contains("after-start"));
    assert_eq!(done.read, ReadDecision::Released);
}

#[tokio::test]
async fn cancelling_the_start_drops_the_release_of_the_first_click() {
    let h = harness();
    stopped_bash_session(&h.core, "sh").await;
    let block = h
        .core
        .propose_block("sh", "echo x", "agent-a", &explained("why"))
        .unwrap();
    h.core
        .approve_run_and_release(&block.id, None, None)
        .unwrap();
    wait_for_stopped_line(&h.core, &block.id).await;

    h.core.cancel_start(&block.id).unwrap();

    assert!(!h.core.block(&block.id).unwrap().release_when_done);
}

#[tokio::test]
async fn run_again_after_a_one_click_run_waits_for_read_approval() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .propose_block("sh", "echo one", "agent-a", &explained("why"))
        .unwrap();
    h.core
        .approve_run_and_release(&block.id, None, None)
        .unwrap();
    wait_for(&h.core, &block.id, BlockState::Finished).await;

    h.core.rerun_block(&block.id).unwrap();
    let again = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert_eq!(again.read, ReadDecision::Undecided);
}

#[tokio::test]
async fn an_auto_run_proposal_on_a_stopped_session_stays_proposed() {
    let h = harness();
    let mut def = Session::from_preset("sh", Preset::Bash, "bash --norc", &[]);
    def.settings.run_policy = Policy::Auto;
    h.core.save_session(def).unwrap();

    let block = h
        .core
        .propose_block("sh", "echo nope", "agent-a", &explained("why"))
        .unwrap();
    let waiting = wait_for(&h.core, &block.id, BlockState::Pending).await;

    assert!(waiting.session_stopped);
    assert!(waiting.output.is_none());
}

#[tokio::test]
async fn a_block_limit_too_large_for_the_clock_means_no_limit() {
    let h = harness();
    bash_session_with_block_limit(&h.core, "sh", Some(u64::MAX)).await;

    let block = propose_in(&h.core, "sh", "echo fine");
    h.core.approve_run(&block.id, None, None).unwrap();

    wait_for(&h.core, &block.id, BlockState::Finished).await;
}

#[tokio::test]
async fn a_block_in_a_session_with_no_limit_runs_past_one_second() {
    let h = harness();
    bash_session_with_block_limit(&h.core, "sh", None).await;

    let block = propose_in(&h.core, "sh", "sleep 2; echo late");
    h.core.approve_run(&block.id, None, None).unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert_eq!(done.output.unwrap().trim(), "late");
}

#[tokio::test]
async fn a_block_in_a_session_with_a_one_second_limit_fails_without_its_end_marker() {
    let h = harness();
    bash_session_with_block_limit(&h.core, "sh", Some(1)).await;

    let block = propose_in(&h.core, "sh", "sleep 3");
    h.core.approve_run(&block.id, None, None).unwrap();
    let failed = wait_for(&h.core, &block.id, BlockState::Failed).await;

    let output = failed.output.unwrap();
    assert_eq!(
        output.lines().next(),
        Some("no end marker after 1s, the session may still be busy")
    );
}

#[tokio::test]
#[ignore = "runs for 130 s"]
async fn a_block_in_a_session_with_no_limit_runs_sleep_130_to_its_end() {
    let h = harness();
    bash_session_with_block_limit(&h.core, "sh", None).await;

    let block = propose_in(&h.core, "sh", "sleep 130; echo slept");
    h.core.approve_run(&block.id, None, None).unwrap();
    for _ in 0..1400 {
        if h.core.block(&block.id).unwrap().state == BlockState::Finished {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let done = h.core.block(&block.id).unwrap();
    assert_eq!(done.state, BlockState::Finished, "{:?}", done.output);
    assert_eq!(done.output.unwrap().trim(), "slept");
}

#[tokio::test]
async fn a_block_that_is_not_finished_or_failed_cannot_be_deleted() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let block = propose_in(&h.core, "sh", "sleep 5");
    assert!(h.core.delete_block(&block.id).is_err());

    h.core.approve_run(&block.id, None, None).unwrap();
    assert!(h.core.delete_block(&block.id).is_err());
    assert_ne!(h.core.block(&block.id).unwrap().state, BlockState::Deleted);
}

fn saved_bash_session(core: &Arc<Core>, name: &str) {
    core.save_session(Session::from_preset(name, Preset::Bash, "bash --norc", &[]))
        .unwrap();
}

fn propose_named(core: &Arc<Core>, name: &str, description: &str) -> Result<Block, String> {
    core.propose_block(
        "sh",
        "ls",
        "agent-a",
        &Explanation {
            name,
            description,
            why: "check the logs",
        },
    )
}

#[tokio::test]
async fn propose_block_refuses_a_missing_bad_or_taken_name_and_a_missing_description() {
    let h = harness();
    saved_bash_session(&h.core, "sh");
    propose_named(&h.core, "pod-restarts", "Lists the pods.").unwrap();

    let errors = [
        propose_named(&h.core, "", "Lists the pods."),
        propose_named(&h.core, "Pod Restarts", "Lists the pods."),
        propose_named(&h.core, "pod-restarts", "Lists the pods."),
        propose_named(&h.core, "pod-logs", " "),
    ]
    .map(|result| result.err().unwrap());

    assert_eq!(
        errors,
        [
            "name is required: a short name for the block, a-z, 0-9, - and _",
            "block names use a-z, 0-9, - and _, at most 40 characters",
            "name pod-restarts is taken by a kept block; pick another, or ask to rerun that one",
            "description is required: say what the code does",
        ]
    );
    assert_eq!(h.core.one_off_blocks_oldest_first().len(), 1);
}

#[tokio::test]
async fn a_name_is_free_again_after_its_block_is_rejected_and_after_it_is_deleted() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let rejected = propose_named(&h.core, "pod-restarts", "Lists the pods.").unwrap();
    h.core.reject_block(&rejected.id, None).unwrap();
    let ran = propose_named(&h.core, "pod-restarts", "Lists the pods.").unwrap();
    h.core.approve_run(&ran.id, None, None).unwrap();
    wait_for(&h.core, &ran.id, BlockState::Finished).await;

    h.core.delete_block(&ran.id).unwrap();

    assert!(h.core.block(&ran.id).is_none());
    propose_named(&h.core, "pod-restarts", "Lists the pods.").unwrap();
}

fn propose_one_off(core: &Arc<Core>, name: &str, code: &str) -> Result<Block, String> {
    core.propose_block(
        "sh",
        code,
        "agent-a",
        &Explanation {
            name,
            description: "Does a thing.",
            why: "to learn a thing",
        },
    )
}

fn propose_one_offs(core: &Arc<Core>, names: std::ops::Range<usize>) {
    for n in names {
        propose_one_off(core, &format!("filler-{n}"), "true").unwrap();
    }
}

fn one_off_ids(core: &Core) -> Vec<String> {
    core.one_off_blocks_oldest_first()
        .into_iter()
        .map(|block| block.id)
        .collect()
}

async fn one_off_that_ran(core: &Arc<Core>, name: &str, code: &str) -> Block {
    let block = propose_one_off(core, name, code).unwrap();
    core.approve_run(&block.id, None, None).unwrap();
    wait_for(core, &block.id, BlockState::Finished).await;
    core.decide_read(&block.id, ReadDecision::Released).unwrap();
    core.block(&block.id).unwrap()
}

#[tokio::test]
async fn the_101st_one_off_block_drops_the_oldest_even_when_it_is_proposed() {
    let h = harness();
    saved_bash_session(&h.core, "sh");
    let oldest = propose_one_off(&h.core, "oldest", "true").unwrap();
    propose_one_offs(&h.core, 1..100);
    assert_eq!(one_off_ids(&h.core).len(), ONE_OFF_KEPT);

    let newest = propose_one_off(&h.core, "newest", "true").unwrap();

    let kept = one_off_ids(&h.core);
    assert_eq!(kept.len(), ONE_OFF_KEPT);
    assert!(h.core.block(&oldest.id).is_none());
    assert_eq!(kept.last(), Some(&newest.id));
}

#[tokio::test]
async fn a_running_one_off_block_stays_past_the_limit_and_the_oldest_other_block_drops() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let running = propose_in(&h.core, "sh", "sleep 2");
    h.core.approve_run(&running.id, None, None).unwrap();
    wait_for(&h.core, &running.id, BlockState::Running).await;
    let oldest_proposed = propose_one_off(&h.core, "oldest-proposed", "true").unwrap();
    propose_one_offs(&h.core, 1..99);

    propose_one_offs(&h.core, 99..100);

    assert!(h.core.block(&oldest_proposed.id).is_none());
    assert_eq!(one_off_ids(&h.core)[0], running.id);
    wait_for(&h.core, &running.id, BlockState::Finished).await;
}

#[tokio::test]
async fn a_one_off_name_proposed_twice_fails_until_its_first_block_drops() {
    let h = harness();
    saved_bash_session(&h.core, "sh");
    propose_one_off(&h.core, "disk", "df -h").unwrap();
    propose_one_offs(&h.core, 1..100);

    let taken = propose_one_off(&h.core, "disk", "df -h").err().unwrap();
    propose_one_offs(&h.core, 100..101);
    let free = propose_one_off(&h.core, "disk", "df -h");

    assert_eq!(
        taken,
        "name disk is taken by a kept block; pick another, or ask to rerun that one"
    );
    assert_eq!(free.unwrap().name.as_deref(), Some("disk"));
}

#[tokio::test]
async fn a_rerun_ask_queued_at_a_restart_loads_with_its_last_run_back() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let mut def = h.core.session("sh").unwrap();
    def.settings.run_policy = Policy::Auto;
    h.core.save_session(def).unwrap();
    let asked = propose_one_off(&h.core, "disk", "echo first-run").unwrap();
    wait_for(&h.core, &asked.id, BlockState::Finished).await;
    let busy = propose_in(&h.core, "sh", "sleep 30");
    wait_for(&h.core, &busy.id, BlockState::Running).await;
    h.core
        .ask_to_rerun_one_off("disk", "agent-a", "to see if it changed")
        .unwrap();
    wait_for(&h.core, &asked.id, BlockState::Queued).await;

    let reopened = Core::open(h.dir.path(), "http://localhost:7471", &h.socket).unwrap();

    let loaded = reopened.block(&asked.id).unwrap();
    assert_eq!(
        (loaded.state, loaded.rerun_ask.is_none()),
        (BlockState::Finished, true)
    );
    assert_eq!(loaded.output.unwrap().trim(), "first-run");
    assert_eq!(one_off_ids(&reopened), [asked.id, busy.id]);
}

#[tokio::test]
async fn a_new_one_off_block_is_kept_when_every_other_kept_block_is_busy() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let mut def = h.core.session("sh").unwrap();
    def.settings.run_policy = Policy::Auto;
    h.core.save_session(def).unwrap();
    let busy = propose_in(&h.core, "sh", "sleep 30");
    wait_for(&h.core, &busy.id, BlockState::Running).await;
    propose_one_offs(&h.core, 0..100);

    let newest = propose_in(&h.core, "sh", "uptime");

    assert_eq!(one_off_ids(&h.core).len(), ONE_OFF_KEPT + 2);
    assert_eq!(one_off_ids(&h.core).last(), Some(&newest.id));
}

#[tokio::test]
async fn reject_on_a_rerun_ask_puts_the_block_below_the_blocks_that_were_newer_when_asked() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let oldest = propose_one_off(&h.core, "oldest", "true").unwrap();
    let moved_up = one_off_that_ran(&h.core, "moved-up", "true").await;
    let asked = one_off_that_ran(&h.core, "asked", "true").await;
    let newer = propose_one_off(&h.core, "newer", "true").unwrap();
    h.core
        .ask_to_rerun_one_off("asked", "agent-a", "to see if it changed")
        .unwrap();
    h.core.rerun_block(&moved_up.id).unwrap();

    h.core.reject_block(&asked.id, None).unwrap();

    assert_eq!(
        one_off_ids(&h.core),
        [oldest.id, asked.id, newer.id, moved_up.id]
    );
}

#[tokio::test]
async fn a_one_off_block_in_an_unknown_session_is_refused() {
    let h = harness();

    let error = propose_one_off(&h.core, "disk", "df -h").err().unwrap();

    assert_eq!(error, "unknown session; pick one from list_sessions");
    assert!(h.core.one_off_blocks_oldest_first().is_empty());
}

#[tokio::test]
async fn a_rerun_ask_moves_the_block_to_the_top_and_waits_for_the_run_click() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let asked = one_off_that_ran(&h.core, "disk", "echo first-run").await;
    let newer = propose_one_off(&h.core, "load", "uptime").unwrap();

    let waiting = h
        .core
        .ask_to_rerun_one_off("disk", "agent-b", "to see if it changed")
        .unwrap();

    assert_eq!(one_off_ids(&h.core), [newer.id, asked.id.clone()]);
    assert_eq!(
        (waiting.state, waiting.output, waiting.read),
        (BlockState::Pending, None, ReadDecision::Undecided)
    );
    let ask = waiting.rerun_ask.unwrap();
    assert_eq!(
        (ask.by.as_str(), ask.why.as_str()),
        ("agent-b", "to see if it changed")
    );
    assert_eq!(ask.last_run.output.unwrap().trim(), "first-run");
}

#[tokio::test]
async fn reject_on_a_rerun_ask_leaves_the_block_ran_with_its_earlier_output_in_its_place() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let older = propose_one_off(&h.core, "older", "true").unwrap();
    let ran = one_off_that_ran(&h.core, "disk", "echo first-run").await;
    let newer = propose_one_off(&h.core, "newer", "true").unwrap();
    h.core
        .ask_to_rerun_one_off("disk", "agent-a", "to see if it changed")
        .unwrap();

    h.core.reject_block(&ran.id, None).unwrap();

    assert_eq!(one_off_ids(&h.core), [older.id, ran.id.clone(), newer.id]);
    let kept = h.core.block(&ran.id).unwrap();
    assert_eq!(
        (kept.state, kept.read, kept.rerun_ask.is_none()),
        (BlockState::Finished, ReadDecision::Released, true)
    );
    assert_eq!(kept.output.unwrap().trim(), "first-run");
}

#[tokio::test]
async fn a_rerun_ask_run_by_the_owner_ends_with_new_output_for_a_new_release() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let marker = h.dir.path().join("runs");
    let code = format!("echo x >> {0}; wc -l < {0}", marker.display());
    let ran = one_off_that_ran(&h.core, "count", &code).await;
    h.core
        .ask_to_rerun_one_off("count", "agent-a", "to count again")
        .unwrap();

    h.core.approve_run(&ran.id, None, None).unwrap();
    let again = wait_for(&h.core, &ran.id, BlockState::Finished).await;

    assert_eq!(again.output.unwrap().trim(), "2");
    assert_eq!(
        (again.read, again.rerun_ask.is_none()),
        (ReadDecision::Undecided, true)
    );
}

#[tokio::test]
async fn a_rerun_ask_is_refused_for_a_block_that_has_not_run_or_that_is_gone() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    propose_one_off(&h.core, "waiting", "true").unwrap();
    let running = propose_one_off(&h.core, "running", "sleep 5").unwrap();
    h.core.approve_run(&running.id, None, None).unwrap();
    wait_for(&h.core, &running.id, BlockState::Running).await;

    let errors = ["waiting", "running", "gone"].map(|name| {
        h.core
            .ask_to_rerun_one_off(name, "agent-a", "to run it again")
            .err()
            .unwrap()
    });

    assert_eq!(
        errors,
        [
            "the block already waits for the owner to run it".to_string(),
            "the block is running; read it once it ends".to_string(),
            "no kept block is named gone: the owner removed it, or it dropped as the oldest of the last 100".to_string(),
        ]
    );
}

#[tokio::test]
async fn delete_takes_a_one_off_block_off_the_page_at_once() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let deleted = one_off_that_ran(&h.core, "deleted", "true").await;

    h.core.delete_block(&deleted.id).unwrap();

    assert!(h.core.one_off_blocks_oldest_first().is_empty());
    propose_one_off(&h.core, "deleted", "true").unwrap();
}

#[tokio::test]
async fn a_rejected_one_off_block_stays_on_the_page_with_its_reason() {
    let h = harness();
    saved_bash_session(&h.core, "sh");
    let rejected = propose_one_off(&h.core, "load", "true").unwrap();

    h.core
        .reject_block(&rejected.id, Some("use the prod session".into()))
        .unwrap();

    let kept: Vec<_> = h
        .core
        .one_off_blocks_oldest_first()
        .into_iter()
        .map(|block| (block.id, block.state, block.note))
        .collect();
    assert_eq!(
        kept,
        [(
            rejected.id,
            BlockState::Rejected,
            Some("use the prod session".to_string())
        )]
    );
}

#[tokio::test]
async fn a_new_proposal_under_a_rejected_name_is_the_one_an_agent_reads() {
    let h = harness();
    saved_bash_session(&h.core, "sh");
    let rejected = propose_one_off(&h.core, "load", "true").unwrap();
    h.core.reject_block(&rejected.id, None).unwrap();

    let again = propose_one_off(&h.core, "load", "echo again").unwrap();

    assert_eq!(h.core.agents_block_named("load").unwrap().id, again.id);
    assert_eq!(one_off_ids(&h.core), [rejected.id, again.id]);
}

#[tokio::test]
async fn a_rejected_one_off_block_is_deleted_by_hand() {
    let h = harness();
    saved_bash_session(&h.core, "sh");
    let rejected = propose_one_off(&h.core, "load", "true").unwrap();
    h.core.reject_block(&rejected.id, None).unwrap();

    h.core.delete_block(&rejected.id).unwrap();

    assert!(h.core.one_off_blocks_oldest_first().is_empty());
}

#[tokio::test]
async fn my_run_again_moves_a_one_off_block_to_the_top() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let older = propose_in(&h.core, "sh", "echo older");
    h.core.approve_run(&older.id, None, None).unwrap();
    wait_for(&h.core, &older.id, BlockState::Finished).await;
    let newer = propose_in(&h.core, "sh", "echo newer");

    h.core.rerun_block(&older.id).unwrap();

    assert_eq!(one_off_ids(&h.core), [newer.id, older.id]);
}

#[tokio::test]
async fn the_101st_one_off_block_survives_a_restart_with_its_output_in_a_private_file() {
    use std::os::unix::fs::PermissionsExt;
    let h = harness();
    bash_session(&h.core, "sh").await;
    propose_one_offs(&h.core, 0..100);
    let newest = one_off_that_ran(&h.core, "newest", "echo kept-output").await;

    let reopened = Core::open(h.dir.path(), "http://localhost:7471", &h.socket).unwrap();

    assert_eq!(reopened.one_off_blocks_oldest_first().len(), ONE_OFF_KEPT);
    let loaded = reopened.block(&newest.id).unwrap();
    assert_eq!(
        (loaded.state, loaded.read, loaded.name.as_deref()),
        (BlockState::Finished, ReadDecision::Released, Some("newest"))
    );
    assert_eq!(loaded.output.unwrap().trim(), "kept-output");
    let mode = std::fs::metadata(h.dir.path().join("one-off.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn a_stored_block_the_owner_wrote_is_dropped_at_load_and_an_agents_block_stays() {
    let dir = tempfile::tempdir().unwrap();
    let owners = Block::new(Home::OneOff, "sh", "echo mine", HUMAN);
    let agents = Block::new(Home::OneOff, "sh", "echo theirs", "agent-a");
    std::fs::write(
        dir.path().join("one-off.json"),
        serde_json::to_string(&[&owners, &agents]).unwrap(),
    )
    .unwrap();

    let core = Core::open(dir.path(), "http://localhost:7471", "unused").unwrap();

    let loaded: Vec<String> = core
        .one_off_blocks_oldest_first()
        .into_iter()
        .map(|block| block.id)
        .collect();
    assert_eq!(loaded, [agents.id]);
}

#[tokio::test]
async fn a_one_off_block_running_at_a_restart_loads_failed_and_a_proposed_one_stays_proposed() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let proposed = propose_one_off(&h.core, "proposed", "true").unwrap();
    let running = propose_in(&h.core, "sh", "sleep 30");
    h.core.approve_run(&running.id, None, None).unwrap();
    wait_for(&h.core, &running.id, BlockState::Running).await;

    let reopened = Core::open(h.dir.path(), "http://localhost:7471", &h.socket).unwrap();

    let failed = reopened.block(&running.id).unwrap();
    assert_eq!(
        (failed.state, failed.output.as_deref()),
        (BlockState::Failed, Some("ai-dev stopped while it ran"))
    );
    assert_eq!(
        reopened.block(&proposed.id).unwrap().state,
        BlockState::Pending
    );
}

#[tokio::test]
async fn a_secret_is_masked_in_the_one_off_file() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    h.core.create_profile("ops").unwrap();
    h.core
        .set_variable(
            ai_dev::core::VariableScope::Profile("ops".into()),
            "token",
            "s3cr3t-value",
            true,
        )
        .unwrap();
    set_profile(&h.core, "ops");

    one_off_that_ran(&h.core, "token", "echo {{token}}").await;

    let file = std::fs::read_to_string(h.dir.path().join("one-off.json")).unwrap();
    assert!(file.contains("echo {{token}}"), "{file}");
    assert!(!file.contains("s3cr3t-value"), "{file}");
}

#[tokio::test]
async fn a_rejected_twin_stays_out_of_reach_once_its_successor_is_deleted() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let rejected = propose_one_off(&h.core, "load", "true").unwrap();
    h.core
        .reject_block(&rejected.id, Some("use replica".into()))
        .unwrap();
    let successor = one_off_that_ran(&h.core, "load", "true").await;

    h.core.delete_block(&successor.id).unwrap();

    assert!(h.core.agents_block_named("load").is_none());
    assert_eq!(one_off_ids(&h.core), [rejected.id]);
}

#[tokio::test]
async fn a_second_reject_with_a_note_gives_the_rejected_block_that_note() {
    let h = harness();
    saved_bash_session(&h.core, "sh");
    let rejected = propose_one_off(&h.core, "load", "true").unwrap();
    h.core.reject_block(&rejected.id, None).unwrap();

    h.core
        .reject_block(&rejected.id, Some("use the prod session".into()))
        .unwrap();

    assert_eq!(
        h.core.block(&rejected.id).unwrap().note.as_deref(),
        Some("use the prod session")
    );
}

#[tokio::test]
async fn buttons_read_the_latest_file_and_keep_only_their_own_last_run() {
    use std::os::unix::fs::PermissionsExt;
    let h = harness();
    bash_session(&h.core, "sh").await;
    let folder = h.dir.path().join("sessions/sh/tools");
    std::fs::create_dir(&folder).unwrap();
    let script = folder.join("hello");
    std::fs::write(&script, "# Says hello\necho hello\n").unwrap();
    let listed = ai_dev::buttons::list(&h.core).unwrap();
    assert_eq!(listed[0].session, "sh");
    assert_eq!(listed[0].description, "Says hello");
    let id = h
        .core
        .run_button("sh", "tools", "hello", Starts::AtOnce)
        .await
        .unwrap()
        .unwrap();
    let block = wait_for(&h.core, &id, BlockState::Finished).await;
    assert_eq!(block.output.as_deref(), Some("hello"));
    assert!(h.core.one_off_blocks_oldest_first().is_empty());
    assert!(h.core.agents_block_named("hello").is_none());
    assert!(h.core.rerun_block(&id).is_err());
    h.core.create_profile("test").unwrap();
    h.core
        .set_variable(
            ai_dev::core::VariableScope::Profile("test".into()),
            "name",
            "updated",
            false,
        )
        .unwrap();
    let mut def = h.core.session("sh").unwrap();
    def.settings.profile = Some("test".into());
    h.core.save_session(def).unwrap();
    std::fs::write(&script, "( echo {{name}} )\n").unwrap();
    let second = h
        .core
        .run_button("sh", "tools", "hello", Starts::AtOnce)
        .await
        .unwrap()
        .unwrap();
    wait_for(&h.core, &second, BlockState::Finished).await;
    assert!(h.core.block(&id).is_none());
    let reopened = Core::open(h.dir.path(), h.core.origin(), &h.socket).unwrap();
    assert_eq!(
        reopened
            .button_run("sh", "tools", "hello")
            .unwrap()
            .output
            .as_deref(),
        Some("updated")
    );
    assert_eq!(
        h.dir
            .path()
            .join("buttons.json")
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    std::fs::write(folder.join("hello.sh"), "echo duplicate").unwrap();
    assert!(
        h.core
            .run_button("sh", "tools", "hello", Starts::AtOnce)
            .await
            .is_err()
    );
}

#[test]
fn buttons_explain_empty_and_invalid_folders() {
    let h = harness();
    assert_eq!(
        ai_dev::buttons::render(&h.core).unwrap(),
        "<div class=\"empty\"><span class=\"big\">No buttons yet.</span><span class=\"mono\">Put a file in sessions/&lt;session&gt;/ or in a group folder inside it.</span></div>"
    );
    let sessions = h.dir.path().join("sessions");
    std::fs::create_dir_all(sessions.join("k8s/tools")).unwrap();
    std::fs::write(sessions.join("k8s/type"), "zsh\n").unwrap();
    std::fs::write(sessions.join("k8s/tools/hello"), "echo hi").unwrap();
    h.core
        .save_session(Session::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
    std::fs::write(sessions.join("sh/bad name.sh"), "echo no").unwrap();
    std::fs::create_dir_all(sessions.join("sh/tools/old")).unwrap();
    std::fs::write(sessions.join("sh/tools/invalid name"), "echo no").unwrap();
    let page = ai_dev::buttons::render(&h.core).unwrap();
    assert!(page.contains("sessions/k8s/type says “zsh”, not bash, iex, psql or mysql"));
    assert!(page.contains("bad name.sh is not a valid block name"));
    assert!(page.contains("sessions/sh/tools/old/: a group holds files, not folders"));
    assert!(page.contains("invalid name is not a valid block name"));
    assert!(!page.contains("<button"));
}

#[test]
fn buttons_show_a_heading_per_session_and_a_subheading_per_group_in_name_order() {
    let h = harness();
    h.core
        .save_session(Session::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
    let sessions = h.dir.path().join("sessions");
    for (group, name) in [("system", "pull"), ("release", "ship"), ("release", "pin")] {
        std::fs::create_dir_all(sessions.join("sh").join(group)).unwrap();
        std::fs::write(sessions.join("sh").join(group).join(name), "echo").unwrap();
    }
    std::fs::create_dir_all(sessions.join("sh/system")).unwrap();
    std::fs::write(sessions.join("sh/system/ship.sh"), "echo").unwrap();
    let listed: Vec<(String, String)> = ai_dev::buttons::list(&h.core)
        .unwrap()
        .into_iter()
        .map(|b| (b.group, b.name))
        .collect();
    let pairs = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(g, n)| (g.to_string(), n.to_string()))
            .collect()
    };
    assert_eq!(
        listed,
        pairs(&[
            ("release", "pin"),
            ("release", "ship"),
            ("system", "pull"),
            ("system", "ship")
        ])
    );
    let page = ai_dev::buttons::render(&h.core).unwrap();
    assert!(page.contains(
        "<h2 class=\"sec name\">sh <span class=\"n\">4 buttons</span></h2><div><h3 class=\"grp\">release</h3>"
    ));
    assert!(page.contains("action=\"/buttons/sh/system/ship/run\""));
}

#[test]
fn scripts_beside_the_session_files_are_buttons_without_a_group() {
    let h = harness();
    let folder = h.dir.path().join("sessions/dev");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("type"), "bash\n").unwrap();
    std::fs::write(folder.join("start"), "bash --norc\n").unwrap();
    std::fs::write(folder.join("setup"), "cd /srv\n").unwrap();
    let names: Vec<String> = (1..=17).map(|n| format!("script-{n:02}")).collect();
    for name in &names {
        std::fs::write(folder.join(format!("{name}.sh")), "# Synthetic\necho hi\n").unwrap();
    }
    let listed = ai_dev::buttons::list(&h.core).unwrap();
    assert_eq!(
        listed.iter().map(|b| b.name.clone()).collect::<Vec<_>>(),
        names
    );
    assert!(
        listed
            .iter()
            .all(|b| b.group.is_empty() && b.error.is_none())
    );
    let page = ai_dev::buttons::render(&h.core).unwrap();
    assert!(!page.contains("<h3"));
    assert!(page.contains(
        "<h2 class=\"sec name\">dev <span class=\"n\">17 buttons</span></h2><div class=\"rows\"><article class=\"r btn-row\" id=\"button-dev~script-01\""
    ));
    assert!(page.contains("action=\"/buttons/dev/script-17/run\""));
    for metadata in ["type", "start", "setup"] {
        assert!(ai_dev::buttons::find(&h.core, "dev", "", metadata).is_err());
    }
}

#[test]
fn direct_buttons_come_before_the_groups_and_follow_the_same_file_rules() {
    let h = harness();
    h.core
        .save_session(Session::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
    let sessions = h.dir.path().join("sessions");
    let folder = sessions.join("sh");
    std::fs::create_dir_all(folder.join("tools/archive")).unwrap();
    std::fs::write(folder.join("tools/hello"), "echo grouped").unwrap();
    for file in [
        "zz-last",
        "hello",
        "start.sh",
        "deploy",
        "deploy.sh",
        ".env",
    ] {
        std::fs::write(folder.join(file), "echo direct").unwrap();
    }
    std::os::unix::fs::symlink(folder.join("gone"), folder.join("zz-last.old")).unwrap();
    let fifo = std::process::Command::new("mkfifo")
        .arg(folder.join("pipe"))
        .status()
        .unwrap();
    assert!(fifo.success());
    let listed: Vec<(String, String, bool)> = ai_dev::buttons::list(&h.core)
        .unwrap()
        .into_iter()
        .map(|b| (b.group, b.name, b.error.is_none()))
        .collect();
    let expected = [
        ("", "deploy", false),
        ("", "deploy", false),
        ("", "hello", true),
        ("", "pipe", false),
        ("", "start", true),
        ("", "zz-last", true),
        ("", "zz-last", false),
        ("tools", "", false),
        ("tools", "hello", true),
    ];
    assert_eq!(
        listed,
        expected.map(|(g, n, ok)| (g.to_string(), n.to_string(), ok))
    );
    let page = ai_dev::buttons::render(&h.core).unwrap();
    assert!(page.contains("more than one file named deploy before the first dot"));
    assert!(page.contains("sessions/sh/tools/archive/: a group holds files, not folders"));
    assert!(!page.contains(".env"));
    assert!(page.contains("pipe: not a regular file"));
    assert_eq!(
        ai_dev::buttons::find(&h.core, "sh", "", "start")
            .unwrap()
            .script,
        "echo direct"
    );
    assert!(ai_dev::buttons::find(&h.core, "sh", "", "deploy").is_err());

    std::fs::create_dir_all(sessions.join("k8s")).unwrap();
    std::fs::write(sessions.join("k8s/type"), "zsh\n").unwrap();
    std::fs::write(sessions.join("k8s/pods"), "kubectl get pods").unwrap();
    let page = ai_dev::buttons::render(&h.core).unwrap();
    assert!(page.contains(
        "<h2 class=\"sec name\">k8s</h2><p class=err>sessions/k8s/type says “zsh”, not bash, iex, psql or mysql</p>"
    ));
    assert!(ai_dev::buttons::find(&h.core, "k8s", "", "pods").is_err());
}

#[tokio::test]
async fn a_direct_button_and_a_grouped_one_of_the_same_name_keep_their_own_runs() {
    use std::os::unix::fs::PermissionsExt;
    let h = harness();
    bash_session(&h.core, "sh").await;
    let folder = h.dir.path().join("sessions/sh");
    std::fs::create_dir(folder.join("tools")).unwrap();
    std::fs::write(folder.join("tools/hello"), "echo grouped").unwrap();
    std::fs::write(folder.join("hello.sh"), "echo direct").unwrap();
    let run = |group: &'static str| {
        let core = h.core.clone();
        async move {
            core.run_button("sh", group, "hello", Starts::AtOnce)
                .await
                .unwrap()
                .unwrap()
        }
    };
    let grouped = run("tools").await;
    wait_for(&h.core, &grouped, BlockState::Finished).await;
    std::fs::write(folder.join("hello.sh"), "echo edited").unwrap();
    let direct = run("").await;
    wait_for(&h.core, &direct, BlockState::Finished).await;
    let reopened = Core::open(h.dir.path(), h.core.origin(), &h.socket).unwrap();
    let output = |group| {
        reopened
            .button_run("sh", group, "hello")
            .unwrap()
            .output
            .unwrap()
    };
    assert_eq!(output(""), "edited");
    assert_eq!(output("tools"), "grouped");
    assert!(reopened.one_off_blocks_oldest_first().is_empty());
    let saved = h.dir.path().join("buttons.json");
    assert_eq!(
        saved.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
}

fn set_profile(core: &Core, profile: &str) {
    let mut def = core.session("sh").unwrap();
    def.settings.profile = Some(profile.into());
    core.save_session(def).unwrap();
}

#[test]
fn old_state_and_variable_files_load_and_drop_unused_fields_on_save() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.json");
    let variables = dir.path().join("variables.json");
    std::fs::write(
        &state,
        r#"{"sessions":[],"passkeys":[],"notebooks":[{"name":"old"}],"one_off_profile":"old"}"#,
    )
    .unwrap();
    std::fs::write(
        &variables,
        r#"{"profiles":{},"notebooks":{"old":{"x":{"value":"secret","secret":true}}}}"#,
    )
    .unwrap();
    let core = Core::open(dir.path(), "http://localhost:7471", "unused").unwrap();
    core.create_profile("test").unwrap();
    core.save_session(Session::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
    for file in [state, variables] {
        assert!(!std::fs::read_to_string(file).unwrap().contains("old"))
    }
    assert!(
        core.propose_block("sh", "true", HUMAN, &explained("why"))
            .is_err()
    );
}

#[test]
fn the_settings_of_an_old_state_file_stay_with_the_folder_of_the_same_name() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.json");
    let old_session = |name: &str| {
        format!(
            r#"{{"name":"{name}","start_command":"","setup_commands":[],"marker_template":"x","profile":null,"run_policy":"auto","read_policy":"auto","idle_timeout_secs":60}}"#
        )
    };
    std::fs::write(
        &state,
        format!(
            r#"{{"sessions":[{},{}],"passkeys":[]}}"#,
            old_session("dev"),
            old_session("gone")
        ),
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("sessions/dev")).unwrap();
    std::fs::write(dir.path().join("sessions/dev/type"), "bash\n").unwrap();
    let core = Core::open(dir.path(), "http://localhost:7471", "unused").unwrap();
    let dev = core.session("dev").unwrap();
    assert_eq!(dev.settings.run_policy, Policy::Auto);
    assert_eq!(dev.settings.read_policy, Policy::Auto);
    assert_eq!(dev.settings.idle_timeout_secs, 60);
    let copy = std::fs::read_to_string(dir.path().join("state-with-sessions.json")).unwrap();
    assert!(copy.contains("gone"));
    let saved = std::fs::read_to_string(&state).unwrap();
    assert!(!saved.contains("gone"));
    assert!(!saved.contains("start_command"));
    std::fs::create_dir_all(dir.path().join("sessions/gone")).unwrap();
    std::fs::write(dir.path().join("sessions/gone/type"), "bash\n").unwrap();
    let reopened = Core::open(dir.path(), "http://localhost:7471", "unused").unwrap();
    assert_eq!(
        reopened.session("gone").unwrap().settings.run_policy,
        Policy::Ask
    );
    assert_eq!(
        reopened.session("dev").unwrap().settings.run_policy,
        Policy::Auto
    );
}

#[test]
fn a_session_folder_reads_missing_start_and_setup_as_empty_and_its_files_on_each_use() {
    let h = harness();
    let folder = h.dir.path().join("sessions/iex-dev");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("type"), "iex\n").unwrap();
    let session = h.core.session("iex-dev").unwrap();
    assert_eq!(session.def.preset, Preset::Iex);
    assert_eq!(session.def.start_command, "");
    assert!(session.def.setup_commands.is_empty());
    std::fs::write(folder.join("start"), "iex -S mix\n").unwrap();
    std::fs::write(folder.join("setup"), "alias A\n\nalias B\n").unwrap();
    let session = h.core.session("iex-dev").unwrap();
    assert_eq!(session.def.start_command, "iex -S mix");
    assert_eq!(session.def.setup_commands, ["alias A", "alias B"]);
}

#[test]
fn saving_the_same_commands_leaves_hand_written_session_files_as_they_are() {
    let h = harness();
    let folder = h.dir.path().join("sessions/sh");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("type"), "bash").unwrap();
    std::fs::write(folder.join("start"), "bash --norc").unwrap();
    std::fs::write(folder.join("setup"), "cd /srv\n\nset -o pipefail").unwrap();
    let mut session = h.core.session("sh").unwrap();
    session.settings.run_policy = Policy::Auto;
    h.core.save_session(session).unwrap();
    let read = |file| std::fs::read_to_string(folder.join(file)).unwrap();
    assert_eq!(read("type"), "bash");
    assert_eq!(read("start"), "bash --norc");
    assert_eq!(read("setup"), "cd /srv\n\nset -o pipefail");
}

#[tokio::test]
async fn a_folder_that_returns_under_a_removed_name_asks_again() {
    let h = harness();
    let mut session = Session::from_preset("sh", Preset::Bash, "", &[]);
    session.settings.run_policy = Policy::Auto;
    h.core.save_session(session).unwrap();
    let folder = h.dir.path().join("sessions/sh");
    std::fs::remove_dir_all(&folder).unwrap();
    h.core.reap_idle_sessions().await;
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("type"), "bash\n").unwrap();
    assert_eq!(
        h.core.session("sh").unwrap().settings.run_policy,
        Policy::Ask
    );
}

#[tokio::test]
async fn a_running_session_whose_folder_is_gone_is_listed_after_a_restart() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    std::fs::remove_dir_all(h.dir.path().join("sessions/sh")).unwrap();
    let reopened = Core::open(h.dir.path(), h.core.origin(), &h.socket).unwrap();
    let listed = reopened.sessions().await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "sh");
    assert!(listed[0].running);
    assert!(listed[0].folder.is_none());
    reopened.stop_session("sh").await;
    assert!(reopened.sessions().await.is_empty());
}

#[tokio::test]
async fn button_start_validates_before_start_and_after_setup_and_rejects_duplicate_starts() {
    let h = harness();
    let folder = h.dir.path().join("sessions/sh/tools");
    let script = folder.join("check");
    let mut session = Session::from_preset(
        "sh",
        Preset::Bash,
        "bash --norc",
        &["echo {{missing}}".into()],
    );
    h.core.save_session(session.clone()).unwrap();
    std::fs::create_dir(&folder).unwrap();
    assert!(
        h.core
            .start_and_run_button("sh", "tools", "check", Starts::AtOnce)
            .await
            .is_err()
    );
    assert!(!h.core.is_running("sh").await);
    std::fs::write(&script, "echo original").unwrap();
    let error = h
        .core
        .start_and_run_button("sh", "tools", "check", Starts::AtOnce)
        .await
        .unwrap_err();
    assert!(error.contains("setup failed"), "{error}");
    assert!(!h.core.is_running("sh").await);
    assert!(h.core.button_run("sh", "tools", "check").is_none());

    session.def.setup_commands = vec![format!("echo 'echo updated' > '{}'", script.display())];
    h.core.save_session(session).unwrap();
    let start = || {
        h.core
            .start_and_run_button("sh", "tools", "check", Starts::AtOnce)
    };
    let (a, b) = tokio::join!(start(), start());
    assert_ne!(a.is_ok(), b.is_ok());
    let id = a.or(b).unwrap().unwrap();
    let done = wait_for(&h.core, &id, BlockState::Finished).await;
    assert_eq!(done.output.as_deref(), Some("updated"));
}

#[tokio::test]
async fn queued_button_has_no_controls_and_offers_restart_if_the_session_stops() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let folder = h.dir.path().join("sessions/sh/tools");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("check"), "echo ready").unwrap();
    let first = propose_in(&h.core, "sh", "sleep 30");
    h.core.approve_run(&first.id, None, None).unwrap();
    wait_for(&h.core, &first.id, BlockState::Running).await;
    let id = h
        .core
        .run_button("sh", "tools", "check", Starts::AtOnce)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(h.core.block(&id).unwrap().state, BlockState::Queued);
    let card = ai_dev::buttons::render(&h.core).unwrap();
    assert!(!card.contains("type=\"password\""));
    assert!(!card.contains("Interrupt"));
    assert!(h.core.interrupt_block(&id).await.is_err());
    h.core.stop_session("sh").await;
    wait_for_stopped_line(&h.core, &id).await;
    assert!(
        ai_dev::buttons::render(&h.core)
            .unwrap()
            .contains("Start sh and run")
    );
}

fn session_folder(home: &Path, name: &str) -> PathBuf {
    let folder = home.join("sessions").join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("type"), "bash\n").unwrap();
    folder
}

#[test]
fn a_session_folder_holds_its_block_seconds_read_on_each_use() {
    let h = harness();
    let folder = session_folder(h.dir.path(), "sh");
    let limit = || h.core.session("sh").unwrap().def.block_timeout_secs;

    assert_eq!(limit(), Some(120));
    std::fs::write(folder.join("block_seconds"), "none\n").unwrap();
    assert_eq!(limit(), None);
    std::fs::write(folder.join("block_seconds"), "600").unwrap();
    assert_eq!(limit(), Some(600));
    assert!(ai_dev::buttons::list(&h.core).unwrap().is_empty());
}

#[test]
fn a_block_seconds_file_that_is_no_limit_ai_dev_knows_keeps_the_session_from_starting() {
    let h = harness();
    let folder = session_folder(h.dir.path(), "sh");
    for word in ["", "0", "-5", "soon"] {
        std::fs::write(folder.join("block_seconds"), word).unwrap();
        assert_eq!(
            h.core.startable_session("sh").err().unwrap(),
            format!(
                "session sh cannot start: sessions/sh/block_seconds says “{word}”, not a whole number above 0 or none"
            )
        );
    }
}

#[test]
fn saving_block_seconds_writes_its_file_only_when_it_changed() {
    let h = harness();
    let folder = session_folder(h.dir.path(), "sh");
    let file = folder.join("block_seconds");
    let save = |limit| {
        let mut session = h.core.session("sh").unwrap();
        session.def.block_timeout_secs = limit;
        h.core.save_session(session).unwrap();
    };

    save(Some(120));
    assert!(!file.exists());
    save(None);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "none\n");
    save(Some(120));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "120\n");
}

#[test]
fn block_seconds_of_an_old_state_file_move_into_the_folder_that_has_none() {
    let dir = tempfile::tempdir().unwrap();
    let kept = |block_seconds: &str| {
        format!(
            r#"{{"profile":null,"run_policy":"auto","read_policy":"ask","idle_timeout_secs":60{block_seconds}}}"#
        )
    };
    let state = dir.path().join("state.json");
    std::fs::write(
        &state,
        format!(
            r#"{{"settings":{{"no-limit":{},"longer":{},"default":{},"unset":{},"has-file":{}}},"passkeys":[]}}"#,
            kept(r#","block_timeout_secs":null"#),
            kept(r#","block_timeout_secs":600"#),
            kept(r#","block_timeout_secs":120"#),
            kept(""),
            kept(r#","block_timeout_secs":600"#),
        ),
    )
    .unwrap();
    for name in ["no-limit", "longer", "default", "unset", "has-file"] {
        session_folder(dir.path(), name);
    }
    let file = |name: &str| dir.path().join("sessions").join(name).join("block_seconds");
    std::fs::write(file("has-file"), "none\n").unwrap();

    let core = Core::open(dir.path(), "http://localhost:7471", "unused").unwrap();

    let limit = |name| core.session(name).unwrap().def.block_timeout_secs;
    assert_eq!(limit("no-limit"), None);
    assert_eq!(limit("longer"), Some(600));
    assert_eq!(limit("default"), Some(120));
    assert_eq!(limit("unset"), Some(120));
    assert_eq!(limit("has-file"), None);
    assert!(!file("default").exists());
    assert!(!file("unset").exists());
    assert_eq!(
        core.session("no-limit").unwrap().settings.run_policy,
        Policy::Auto
    );
    assert!(
        !std::fs::read_to_string(&state)
            .unwrap()
            .contains("block_timeout_secs")
    );
}
