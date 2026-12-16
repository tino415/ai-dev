use std::sync::Arc;
use std::time::Duration;

use ai_dev::core::{Core, Explanation};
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
    let mut def = SessionDef::from_preset(name, Preset::Bash, "bash --norc", &[]);
    def.block_timeout_secs = block_timeout_secs;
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
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;

    let block = h
        .core
        .add_block("nb", "sh", "echo hello\nseq 1 300", HUMAN)
        .unwrap();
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
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;

    let block = h
        .core
        .add_block("nb", "sh", "echo semi \\;", HUMAN)
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert_eq!(done.output.unwrap().trim(), "semi ;");
}

#[tokio::test]
async fn agent_block_waits_for_the_run_click_and_output_for_the_release() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;

    let block = h
        .core
        .add_block("nb", "sh", "echo proposed", "agent-a")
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
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let mut def = h.core.session("sh").unwrap();
    def.run_policy = Policy::Auto;
    def.read_policy = Policy::Auto;
    h.core.save_session(def).unwrap();

    let block = h
        .core
        .add_block("nb", "sh", "echo automatic", "agent-a")
        .unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(done.output.unwrap().contains("automatic"));
    assert_eq!(done.read, ReadDecision::Released);
}

#[tokio::test]
async fn a_failed_agent_block_is_released_under_an_auto_read_policy() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let mut def = h.core.session("sh").unwrap();
    def.run_policy = Policy::Auto;
    def.read_policy = Policy::Auto;
    h.core.save_session(def).unwrap();

    let block = h
        .core
        .add_block("nb", "sh", "echo {{undefined}}", "agent-a")
        .unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Failed).await;

    assert_eq!(done.read, ReadDecision::Released);
}

#[tokio::test]
async fn an_agent_cannot_join_as_human_or_replace_an_existing_session() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    h.core
        .save_session(SessionDef::from_preset("prod", Preset::Bash, "", &[]))
        .unwrap();

    assert!(h.core.request_join("nb", HUMAN).is_err());
    let clash = SessionDef::from_preset("prod", Preset::Bash, "", &[]);
    assert!(
        h.core
            .propose_session("nb", "agent-a", clash, "to compare")
            .is_err()
    );
}

#[tokio::test]
async fn edited_code_runs_and_keeps_the_proposal_and_note() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;

    let block = h
        .core
        .add_block("nb", "sh", "echo original", "agent-a")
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
    h.core.create_notebook("nb").unwrap();
    h.core.create_profile("prod").unwrap();
    h.core
        .set_variable(
            ai_dev::core::VariableScope::Profile("prod".into()),
            "pw",
            "s3cr3t-value",
            true,
        )
        .unwrap();
    h.core
        .set_notebook_profile("nb", Some("prod".into()))
        .unwrap();
    bash_session(&h.core, "sh").await;

    let block = h
        .core
        .add_block("nb", "sh", "echo {{pw}}", "agent-a")
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    let output = done.output.unwrap();
    assert!(output.contains("***"));
    assert!(!output.contains("s3cr3t-value"));
    let notebook_file = std::fs::read_to_string(h.dir.path().join("notebooks/nb.md")).unwrap();
    assert!(!notebook_file.contains("s3cr3t-value"));
    assert!(notebook_file.contains("{{pw}}"));
}

#[tokio::test]
async fn unknown_variable_fails_the_block_without_typing_anything() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;

    let block = h
        .core
        .add_block("nb", "sh", "echo {{missing}}", HUMAN)
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    let failed = wait_for(&h.core, &block.id, BlockState::Failed).await;

    assert!(failed.output.unwrap().contains("missing"));
}

#[tokio::test]
async fn notebook_file_holds_blocks_and_no_output_and_survives_a_restart() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .add_block("nb", "sh", "echo visible-only-in-memory", HUMAN)
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    wait_for(&h.core, &block.id, BlockState::Finished).await;

    let file = std::fs::read_to_string(h.dir.path().join("notebooks/nb.md")).unwrap();
    assert!(file.contains("echo visible-only-in-memory"));
    assert!(!file.contains("AIDEV_"));
    assert_eq!(file.matches("visible-only-in-memory").count(), 1);

    let reopened = Core::open(h.dir.path(), "http://localhost:7471", &h.socket).unwrap();
    let blocks = reopened.blocks("nb");
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].state, BlockState::Saved);
    assert!(blocks[0].output.is_none());
}

#[tokio::test]
async fn two_notebooks_share_one_session_and_keep_their_outputs_apart() {
    let h = harness();
    h.core.create_notebook("one").unwrap();
    h.core.create_notebook("two").unwrap();
    bash_session(&h.core, "sh").await;

    let first = h
        .core
        .add_block("one", "sh", "sleep 1; echo first-output", HUMAN)
        .unwrap();
    let second = h
        .core
        .add_block("two", "sh", "echo second-output", HUMAN)
        .unwrap();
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
    def.idle_timeout_secs = 1;
    h.core.save_session(def).unwrap();
    assert!(h.core.is_running("sh").await);

    tokio::time::sleep(Duration::from_millis(1500)).await;
    h.core.reap_idle_sessions().await;

    assert!(!h.core.is_running("sh").await);
}

#[tokio::test]
async fn revoked_notebook_tokens_are_refused() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    let ai_dev::core::JoinOutcome::Pending { .. } = h.core.request_join("nb", "agent-a").unwrap()
    else {
        panic!("expected a pending join");
    };
    let join_id = h.core.pending_joins("nb")[0].id.clone();
    assert!(h.core.pending_joins("nb").len() == 1);
    h.core.approve_join(&join_id).unwrap();
    let ai_dev::core::JoinOutcome::Token(token) = h.core.request_join("nb", "agent-a").unwrap()
    else {
        panic!("expected a token after approval");
    };

    assert_eq!(h.core.admit(&token).unwrap().agent, "agent-a");
    let token_id = h.core.notebook("nb").unwrap().tokens[0].id.clone();
    h.core.revoke_token("nb", &token_id).unwrap();

    assert!(h.core.admit(&token).is_none());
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
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;

    let block = h
        .core
        .add_block("nb", "sh", "echo a\necho b", "agent-a")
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
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let reopened = Core::open(h.dir.path(), "http://localhost:7471", &h.socket).unwrap();

    reopened.start_session("sh").await.unwrap();
    let block = reopened
        .add_block("nb", "sh", "echo adopted", HUMAN)
        .unwrap();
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
    let def = SessionDef::from_preset(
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
    h.core.create_notebook("nb").unwrap();
    h.core
        .save_session(SessionDef::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
    h.core.start_session("sh").await.unwrap();

    let block = h
        .core
        .add_block("nb", "sh", "shopt login_shell", HUMAN)
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    let output = done.output.unwrap();
    assert!(
        output.contains("login_shell") && output.contains("on"),
        "{output:?}"
    );
}

#[tokio::test]
async fn the_composer_keeps_the_session_i_last_ran_in_after_a_sessions_change() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "first").await;
    bash_session(&h.core, "second").await;
    h.core
        .add_block("nb", "first", "echo a", "agent-a")
        .unwrap();
    h.core.add_block("nb", "second", "echo b", HUMAN).unwrap();

    h.core.stop_session("first").await;
    let composer =
        ai_dev::notebook_view::render(&h.core, "nb", ai_dev::notebook_view::Part::Composer).await;

    assert!(
        composer.contains("<option selected>second</option>"),
        "{composer}"
    );
}

async fn stopped_bash_session(core: &Arc<Core>, name: &str) {
    bash_session(core, name).await;
    core.stop_session(name).await;
}

#[tokio::test]
async fn run_on_a_stopped_session_leaves_the_block_proposed() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    stopped_bash_session(&h.core, "sh").await;
    let block = h.core.add_block("nb", "sh", "echo hi", "agent-a").unwrap();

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
    h.core.create_notebook("nb").unwrap();
    stopped_bash_session(&h.core, "sh").await;
    let block = h
        .core
        .add_block("nb", "sh", "echo started-for-you", HUMAN)
        .unwrap();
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
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .add_block("nb", "sh", "echo {{later}}-second-time", HUMAN)
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    wait_for(&h.core, &block.id, BlockState::Failed).await;
    let scope = ai_dev::core::VariableScope::Notebook("nb".into());
    h.core.set_variable(scope, "later", "now", false).unwrap();

    h.core.rerun_block(&block.id).unwrap();
    let again = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(again.output.unwrap().contains("now-second-time"));
    assert_eq!(h.core.blocks("nb").len(), 1);
}

#[tokio::test]
async fn run_again_on_an_agents_block_waits_for_read_approval_again() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h.core.add_block("nb", "sh", "echo one", "agent-a").unwrap();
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
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .add_block("nb", "sh", "echo one-click", "agent-a")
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
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .add_block("nb", "sh", "sleep 2; echo held", "agent-a")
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
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h.core.add_block("nb", "sh", "echo one", "agent-a").unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert!(h.core.hold_read(&block.id).is_err());
}

#[tokio::test]
async fn a_failing_block_run_and_released_is_released() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .add_block("nb", "sh", "echo {{undefined}}", "agent-a")
        .unwrap();

    h.core
        .approve_run_and_release(&block.id, None, None)
        .unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Failed).await;

    assert_eq!(done.read, ReadDecision::Released);
}

#[tokio::test]
async fn run_and_release_on_a_block_i_wrote_is_refused() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h.core.add_block("nb", "sh", "echo mine", HUMAN).unwrap();

    let refused = h.core.approve_run_and_release(&block.id, None, None);

    assert!(refused.is_err());
    assert_eq!(h.core.block(&block.id).unwrap().state, BlockState::Pending);
}

#[tokio::test]
async fn start_and_run_keeps_the_release_of_the_first_click() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    stopped_bash_session(&h.core, "sh").await;
    let block = h
        .core
        .add_block("nb", "sh", "echo after-start", "agent-a")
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
    h.core.create_notebook("nb").unwrap();
    stopped_bash_session(&h.core, "sh").await;
    let block = h.core.add_block("nb", "sh", "echo x", "agent-a").unwrap();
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
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h.core.add_block("nb", "sh", "echo one", "agent-a").unwrap();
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
    h.core.create_notebook("nb").unwrap();
    let mut def = SessionDef::from_preset("sh", Preset::Bash, "bash --norc", &[]);
    def.run_policy = Policy::Auto;
    h.core.save_session(def).unwrap();

    let block = h
        .core
        .propose_block("nb", "sh", "echo nope", "agent-a", &explained("why"))
        .unwrap();
    let waiting = wait_for(&h.core, &block.id, BlockState::Pending).await;

    assert!(waiting.session_stopped);
    assert!(waiting.output.is_none());
}

#[tokio::test]
async fn a_deleted_block_that_has_run_leaves_the_page_and_the_notebook_file() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .add_block("nb", "sh", "echo deleteme", HUMAN)
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    wait_for(&h.core, &block.id, BlockState::Finished).await;

    h.core.delete_block(&block.id).unwrap();
    h.core.delete_block(&block.id).unwrap();

    let deleted = h.core.block(&block.id).unwrap();
    assert_eq!(deleted.state, BlockState::Deleted);
    assert!(deleted.output.is_none() && deleted.code.is_empty());
    let file = std::fs::read_to_string(h.dir.path().join("notebooks/nb.md")).unwrap();
    assert!(!file.contains("deleteme"));
    let view = ai_dev::notebook_view::render(
        &h.core,
        "nb",
        ai_dev::notebook_view::Part::Block(block.id.clone()),
    )
    .await;
    assert!(
        view.contains(" hidden></div>") && !view.contains("deleteme"),
        "{view}"
    );
}

fn notebook_file(h: &Harness) -> std::path::PathBuf {
    h.dir.path().join("notebooks/nb.md")
}

#[tokio::test]
async fn creating_a_notebook_over_an_existing_file_keeps_its_blocks() {
    let h = harness();
    let text = "# nb\n\n```sh session=sh author=human id=abc\necho from-git\n```\n";
    std::fs::create_dir_all(h.dir.path().join("notebooks")).unwrap();
    std::fs::write(notebook_file(&h), text).unwrap();

    h.core.create_notebook("nb").unwrap();

    let blocks = h.core.blocks("nb");
    assert_eq!(blocks.len(), 1);
    assert_eq!(
        (blocks[0].id.as_str(), blocks[0].code.as_str()),
        ("abc", "echo from-git")
    );
    assert_eq!(blocks[0].state, BlockState::Saved);
    assert_eq!(std::fs::read_to_string(notebook_file(&h)).unwrap(), text);
}

#[tokio::test]
async fn a_press_after_the_file_changed_loads_it_and_runs_nothing() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .add_block("nb", "sh", "echo before", "agent-a")
        .unwrap();
    let edited = format!(
        "# nb\n\n```sh session=sh author=agent-a id={}\necho edited-on-disk\n```\n",
        block.id
    );
    std::fs::write(notebook_file(&h), &edited).unwrap();

    let error = h.core.approve_run(&block.id, None, None).err().unwrap();

    assert_eq!(
        error,
        "nb.md changed on disk. It was loaded again and nothing ran."
    );
    assert_eq!(std::fs::read_to_string(notebook_file(&h)).unwrap(), edited);
    let loaded = h.core.block(&block.id).unwrap();
    assert_eq!(
        (loaded.state, loaded.code.as_str()),
        (BlockState::Saved, "echo edited-on-disk")
    );
}

#[tokio::test]
async fn a_block_whose_text_did_not_change_keeps_its_output_through_a_load() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .add_block("nb", "sh", "echo kept-output", HUMAN)
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    let finished = wait_for(&h.core, &block.id, BlockState::Finished).await;
    let written = std::fs::read_to_string(notebook_file(&h)).unwrap();
    let added = "\n```sh session=sh author=human id=added\necho new\n```\n";
    std::fs::write(notebook_file(&h), format!("{written}{added}")).unwrap();

    h.core.load_notebook_file_if_changed("nb");

    let blocks = h.core.blocks("nb");
    assert_eq!(blocks.len(), 2);
    assert_eq!(
        (blocks[0].state, &blocks[0].output),
        (BlockState::Finished, &finished.output)
    );
    assert_eq!(
        (blocks[1].id.as_str(), blocks[1].state),
        ("added", BlockState::Saved)
    );
}

#[tokio::test]
async fn a_file_with_a_repeated_id_is_refused_and_not_written() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let kept = h
        .core
        .add_block("nb", "sh", "echo kept", "agent-a")
        .unwrap();
    let repeated = "# nb\n\n```sh session=sh author=human id=abc\nls\n```\n\n```sh session=sh author=human id=abc\npwd\n```\n";
    std::fs::write(notebook_file(&h), repeated).unwrap();

    let error = h
        .core
        .add_block("nb", "sh", "echo more", HUMAN)
        .err()
        .unwrap();

    assert_eq!(error, "nb.md: block id abc is used twice");
    assert_eq!(
        std::fs::read_to_string(notebook_file(&h)).unwrap(),
        repeated
    );
    let blocks = h.core.blocks("nb");
    assert_eq!((blocks.len(), blocks[0].id.as_str()), (1, kept.id.as_str()));
}

#[tokio::test]
async fn an_agents_block_with_a_why_on_two_lines_keeps_its_output_through_a_load() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h
        .core
        .propose_block(
            "nb",
            "sh",
            "echo kept",
            "agent-a",
            &Explanation {
                name: "kept",
                description: "Prints kept\non two lines.",
                why: "check the\nlogs",
            },
        )
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    wait_for(&h.core, &block.id, BlockState::Finished).await;
    let written = std::fs::read_to_string(notebook_file(&h)).unwrap();
    std::fs::write(
        notebook_file(&h),
        format!("{written}\n```sh session=sh author=human id=added\nls\n```\n"),
    )
    .unwrap();

    h.core.load_notebook_file_if_changed("nb");

    assert_eq!(h.core.block(&block.id).unwrap().state, BlockState::Finished);
}

#[tokio::test]
async fn a_notebook_over_a_copy_of_another_notebooks_file_is_not_loaded() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    h.core
        .save_session(SessionDef::from_preset(
            "sh",
            Preset::Bash,
            "bash --norc",
            &[],
        ))
        .unwrap();
    let block = h
        .core
        .add_block("nb", "sh", "echo original", "agent-a")
        .unwrap();
    std::fs::copy(notebook_file(&h), h.dir.path().join("notebooks/copy.md")).unwrap();

    h.core.create_notebook("copy").unwrap();

    let expected = format!("copy.md: block id {} is used in notebook nb", block.id);
    assert_eq!(h.core.notebook_file_error("copy"), Some(expected));
    assert!(h.core.blocks("copy").is_empty());
}

#[tokio::test]
async fn a_missing_file_keeps_the_blocks_and_is_not_written() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    h.core
        .save_session(SessionDef::from_preset(
            "sh",
            Preset::Bash,
            "bash --norc",
            &[],
        ))
        .unwrap();
    let block = h
        .core
        .add_block("nb", "sh", "echo kept", "agent-a")
        .unwrap();
    std::fs::remove_file(notebook_file(&h)).unwrap();

    let error = h
        .core
        .add_block("nb", "sh", "echo more", HUMAN)
        .err()
        .unwrap();

    assert_eq!(error, "nb.md is missing");
    assert!(!notebook_file(&h).exists());
    assert_eq!(h.core.blocks("nb").len(), 1);
    assert_eq!(h.core.block(&block.id).unwrap().state, BlockState::Pending);
}

#[tokio::test]
async fn a_rejected_block_and_its_note_survive_a_load() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    h.core
        .save_session(SessionDef::from_preset(
            "sh",
            Preset::Bash,
            "bash --norc",
            &[],
        ))
        .unwrap();
    let block = h.core.add_block("nb", "sh", "echo no", "agent-a").unwrap();
    h.core
        .reject_block(&block.id, Some("use the replica".into()))
        .unwrap();
    std::fs::write(
        notebook_file(&h),
        "# nb\n\n```sh session=sh author=human id=added\nls\n```\n",
    )
    .unwrap();

    h.core.load_notebook_file_if_changed("nb");

    let rejected = h.core.block(&block.id).unwrap();
    assert_eq!(
        (rejected.state, rejected.note.as_deref()),
        (BlockState::Rejected, Some("use the replica"))
    );
}

#[tokio::test]
async fn a_block_limit_too_large_for_the_clock_means_no_limit() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session_with_block_limit(&h.core, "sh", Some(u64::MAX)).await;

    let block = h.core.add_block("nb", "sh", "echo fine", HUMAN).unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();

    wait_for(&h.core, &block.id, BlockState::Finished).await;
}

#[tokio::test]
async fn a_block_in_a_session_with_no_limit_runs_past_one_second() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session_with_block_limit(&h.core, "sh", None).await;

    let block = h
        .core
        .add_block("nb", "sh", "sleep 2; echo late", HUMAN)
        .unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    let done = wait_for(&h.core, &block.id, BlockState::Finished).await;

    assert_eq!(done.output.unwrap().trim(), "late");
}

#[tokio::test]
async fn a_block_in_a_session_with_a_one_second_limit_fails_without_its_end_marker() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session_with_block_limit(&h.core, "sh", Some(1)).await;

    let block = h.core.add_block("nb", "sh", "sleep 3", HUMAN).unwrap();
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
    h.core.create_notebook("nb").unwrap();
    bash_session_with_block_limit(&h.core, "sh", None).await;

    let block = h
        .core
        .add_block("nb", "sh", "sleep 130; echo slept", HUMAN)
        .unwrap();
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
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = h.core.add_block("nb", "sh", "sleep 5", HUMAN).unwrap();
    assert!(h.core.delete_block(&block.id).is_err());

    h.core.approve_run(&block.id, None, None).unwrap();
    assert!(h.core.delete_block(&block.id).is_err());
    assert_ne!(h.core.block(&block.id).unwrap().state, BlockState::Deleted);
}

fn saved_bash_session(core: &Arc<Core>, name: &str) {
    core.save_session(SessionDef::from_preset(
        name,
        Preset::Bash,
        "bash --norc",
        &[],
    ))
    .unwrap();
}

fn propose_named(core: &Arc<Core>, name: &str, description: &str) -> Result<Block, String> {
    core.propose_block(
        "nb",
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
    h.core.create_notebook("nb").unwrap();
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
            "name pod-restarts is taken in this notebook, pick another",
            "description is required: say what the code does",
        ]
    );
    assert_eq!(h.core.blocks("nb").len(), 1);
}

#[tokio::test]
async fn a_name_is_free_again_after_its_block_is_rejected_and_after_it_is_deleted() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let rejected = propose_named(&h.core, "pod-restarts", "Lists the pods.").unwrap();
    h.core.reject_block(&rejected.id, None).unwrap();
    let ran = propose_named(&h.core, "pod-restarts", "Lists the pods.").unwrap();
    h.core.approve_run(&ran.id, None, None).unwrap();
    wait_for(&h.core, &ran.id, BlockState::Finished).await;

    h.core.delete_block(&ran.id).unwrap();

    let deleted = h.core.block(&ran.id).unwrap();
    assert_eq!((deleted.name, deleted.description), (None, None));
    propose_named(&h.core, "pod-restarts", "Lists the pods.").unwrap();
}

#[tokio::test]
async fn a_block_whose_name_changed_in_the_file_becomes_saved() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    bash_session(&h.core, "sh").await;
    let block = propose_named(&h.core, "pod-restarts", "Lists the pods.").unwrap();
    h.core.approve_run(&block.id, None, None).unwrap();
    wait_for(&h.core, &block.id, BlockState::Finished).await;
    let written = std::fs::read_to_string(notebook_file(&h)).unwrap();
    std::fs::write(
        notebook_file(&h),
        written.replace("Name: pod-restarts", "Name: pod-list"),
    )
    .unwrap();

    h.core.load_notebook_file_if_changed("nb");

    let loaded = h.core.block(&block.id).unwrap();
    assert_eq!(
        (loaded.state, loaded.name.as_deref(), loaded.output),
        (BlockState::Saved, Some("pod-list"), None)
    );
}

#[tokio::test]
async fn a_bad_name_pressed_after_the_file_changed_loads_the_file_first() {
    let h = harness();
    h.core.create_notebook("nb").unwrap();
    saved_bash_session(&h.core, "sh");
    std::fs::write(
        notebook_file(&h),
        "# nb\n\n```sh session=sh author=human id=added\nls\n```\n",
    )
    .unwrap();

    let error = h
        .core
        .add_my_block("nb", "sh", "uptime", "My Block", "")
        .err()
        .unwrap();

    assert_eq!(
        error,
        "nb.md changed on disk. It was loaded again and nothing ran."
    );
    assert_eq!(h.core.blocks("nb")[0].id, "added");
}

// one-off blocks

fn propose_one_off(core: &Arc<Core>, name: &str, code: &str) -> Result<Block, String> {
    core.propose_one_off_block(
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
    let running = h
        .core
        .add_my_one_off_block("sh", "sleep 2", "", "")
        .unwrap();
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
        "name disk is taken by a kept one-off block; pick another, or ask to rerun that one"
    );
    assert_eq!(free.unwrap().name.as_deref(), Some("disk"));
}

#[tokio::test]
async fn a_one_off_name_i_use_is_refused_to_an_agent_with_no_hint_to_rerun_it() {
    let h = harness();
    saved_bash_session(&h.core, "sh");
    h.core
        .add_my_one_off_block("sh", "df -h", "disk", "")
        .unwrap();

    let taken = propose_one_off(&h.core, "disk", "df -h").err().unwrap();

    assert_eq!(
        taken,
        "name disk is taken by a kept one-off block; pick another"
    );
}

#[tokio::test]
async fn a_rerun_ask_queued_at_a_restart_loads_with_its_last_run_back() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let mut def = h.core.session("sh").unwrap();
    def.run_policy = Policy::Auto;
    h.core.save_session(def).unwrap();
    let asked = propose_one_off(&h.core, "disk", "echo first-run").unwrap();
    wait_for(&h.core, &asked.id, BlockState::Finished).await;
    let busy = h
        .core
        .add_my_one_off_block("sh", "sleep 30", "", "")
        .unwrap();
    h.core.approve_run(&busy.id, None, None).unwrap();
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
    def.run_policy = Policy::Auto;
    h.core.save_session(def).unwrap();
    let busy = h
        .core
        .add_my_one_off_block("sh", "sleep 30", "", "")
        .unwrap();
    h.core.approve_run(&busy.id, None, None).unwrap();
    wait_for(&h.core, &busy.id, BlockState::Running).await;
    propose_one_offs(&h.core, 0..100);

    let mine = h.core.add_my_one_off_block("sh", "uptime", "", "").unwrap();

    assert_eq!(one_off_ids(&h.core).len(), ONE_OFF_KEPT + 2);
    assert_eq!(one_off_ids(&h.core).last(), Some(&mine.id));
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
async fn a_rerun_ask_is_refused_for_a_block_that_has_not_run_or_that_i_wrote() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    propose_one_off(&h.core, "waiting", "true").unwrap();
    let mine = h
        .core
        .add_my_one_off_block("sh", "true", "mine", "")
        .unwrap();
    h.core.approve_run(&mine.id, None, None).unwrap();
    wait_for(&h.core, &mine.id, BlockState::Finished).await;
    let running = propose_one_off(&h.core, "running", "sleep 5").unwrap();
    h.core.approve_run(&running.id, None, None).unwrap();
    wait_for(&h.core, &running.id, BlockState::Running).await;

    let errors = ["waiting", "running", "mine", "gone"].map(|name| {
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
            "no kept one-off block is named mine: the owner removed it, or it dropped as the oldest of the last 100".to_string(),
            "no kept one-off block is named gone: the owner removed it, or it dropped as the oldest of the last 100".to_string(),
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

    assert_eq!(
        h.core.agents_one_off_block_named("load").unwrap().id,
        again.id
    );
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
    let older = h
        .core
        .add_my_one_off_block("sh", "echo older", "", "")
        .unwrap();
    h.core.approve_run(&older.id, None, None).unwrap();
    wait_for(&h.core, &older.id, BlockState::Finished).await;
    let newer = h
        .core
        .add_my_one_off_block("sh", "echo newer", "", "")
        .unwrap();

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

#[tokio::test]
async fn a_one_off_block_running_at_a_restart_loads_failed_and_a_proposed_one_stays_proposed() {
    let h = harness();
    bash_session(&h.core, "sh").await;
    let proposed = propose_one_off(&h.core, "proposed", "true").unwrap();
    let running = h
        .core
        .add_my_one_off_block("sh", "sleep 30", "", "")
        .unwrap();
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
    h.core.set_one_off_profile(Some("ops".into())).unwrap();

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

    assert!(h.core.agents_one_off_block_named("load").is_none());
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
    let folder = h.dir.path().join("buttons/sh");
    std::fs::create_dir(&folder).unwrap();
    let script = folder.join("hello");
    std::fs::write(&script, "# Says hello\necho hello\n").unwrap();
    let listed = ai_dev::buttons::list(&h.core).unwrap();
    assert_eq!(listed[0].session, "sh");
    assert_eq!(listed[0].description, "Says hello");
    let id = h.core.run_button("sh", "hello").await.unwrap();
    let block = wait_for(&h.core, &id, BlockState::Finished).await;
    assert_eq!(block.output.as_deref(), Some("hello"));
    assert!(h.core.one_off_blocks_oldest_first().is_empty());
    assert!(h.core.agents_one_off_block_named("hello").is_none());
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
    def.profile = Some("test".into());
    h.core.save_session(def).unwrap();
    std::fs::write(&script, "( echo {{name}} )\n").unwrap();
    let second = h.core.run_button("sh", "hello").await.unwrap();
    wait_for(&h.core, &second, BlockState::Finished).await;
    assert!(h.core.block(&id).is_none());
    let reopened = Core::open(h.dir.path(), h.core.origin(), &h.socket).unwrap();
    assert_eq!(
        reopened
            .button_run("sh", "hello")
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
    assert!(h.core.run_button("sh", "hello").await.is_err());
}

#[test]
fn buttons_explain_empty_and_invalid_folders() {
    let h = harness();
    assert_eq!(
        ai_dev::buttons::render(&h.core).unwrap(),
        "No buttons yet. A file in buttons/&lt;session&gt;/ is a button of that session."
    );
    std::fs::create_dir(h.dir.path().join("buttons/missing")).unwrap();
    h.core
        .save_session(SessionDef::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
    std::fs::create_dir(h.dir.path().join("buttons/sh")).unwrap();
    std::fs::write(h.dir.path().join("buttons/sh/invalid name"), "echo no").unwrap();
    let page = ai_dev::buttons::render(&h.core).unwrap();
    assert!(page.contains("no session named missing"));
    assert!(page.contains("invalid name is not a valid block name"));
    assert!(!page.contains("<button"));
}
