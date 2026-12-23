//! The manual eval workflow (R7.4): dispatch only, the key from a repository secret, no schedule, and never the real-app suite.
use std::path::PathBuf;

fn text() -> String {
    std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/eval.yml")).expect(".github/workflows/eval.yml")
}

#[test]
fn it_runs_only_when_someone_dispatches_it() {
    let w = text();
    let on = w.split("jobs:").next().unwrap();
    assert!(on.contains("workflow_dispatch:"), "{on}");
    for forbidden in ["schedule:", "cron:", "push:", "pull_request", "pull_request_target:", "workflow_run:"] {
        assert!(!on.contains(forbidden), "the eval costs money: no `{forbidden}` trigger");
    }
}

#[test]
fn the_key_is_a_repository_secret_given_to_one_step_and_the_token_is_read_only() {
    let w = text();
    assert!(w.contains("secrets.ANTHROPIC_API_KEY"));
    assert_eq!(w.matches("secrets.ANTHROPIC_API_KEY").count(), 1, "the secret goes to one step only");
    assert!(w.contains("permissions:") && w.contains("contents: read"));
    assert!(!w.contains("contents: write") && !w.contains("id-token"));
    assert!(w.contains("persist-credentials: false"));
    // not echoed
    assert!(!w.to_lowercase().contains("echo $anthropic") && !w.contains("echo \"$ANTHROPIC") && !w.contains("set -x"));
}

#[test]
fn the_results_are_uploaded_and_the_real_app_suite_is_never_run_here() {
    let w = text();
    assert!(w.contains("actions/upload-artifact@") && w.contains("results.json") || w.contains("eval-results"));
    assert!(!w.contains("--real-apps"), "real desktops are never driven from CI");
    assert!(w.contains("deskhand eval") && w.contains("--llm"));
    assert!(w.contains("if: ${{ !cancelled() }}") || w.contains("if: always()"), "the artifact is uploaded even when the run failed");
}

#[test]
fn a_router_address_comes_from_an_input_or_a_repository_variable_and_is_never_written_in_the_file() {
    let w = text();
    assert!(w.contains("vars.EVAL_BASE_URL") && w.contains("inputs.base_url"));
    assert!(w.contains("--base-url \"$EVAL_BASE_URL\""));
    // the address is passed to the one step that has the key, and no other step gets it
    assert_eq!(w.matches("EVAL_BASE_URL:").count(), 1);
    assert!(!w.contains("http://") && !w.contains("https://cloud.") && !w.contains("shippedbyallen"), "no address in the file");
}
