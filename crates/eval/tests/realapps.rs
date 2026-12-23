//! The real-app suite (R7.4): tasks for a real desktop through a daemon. These tests never touch one: they check what the suite
//! is allowed to run, and they run it over the in-memory fake behind the same tool surface.
use deskhand_core::{Engine, FakePlatform, Policy};
use deskhand_eval::llm::{ApiKey, LlmAgent, LlmConfig};
use deskhand_eval::realapps::{real_tasks, refuse_in_ci, run_real_apps, select_real_tasks, FOREGROUND_TOOLS};
use deskhand_eval::testkit::{text_turn, tool_turn, MockAnthropic};
use deskhand_mcp::Local;
use serde_json::json;

const KEY: &str = "sk-ant-test-0123456789abcdefghijklmnop";

#[test]
fn the_suite_has_background_tasks_and_at_least_one_that_needs_the_front() {
    let all = real_tasks();
    assert!(all.len() >= 3);
    assert!(all.iter().any(|t| t.foreground), "one task exercises the foreground path");
    assert!(all.iter().filter(|t| !t.foreground).count() >= 2);
    let mut ids: Vec<_> = all.iter().map(|t| t.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), all.len(), "unique ids");
    assert!(all.iter().any(|t| t.app == "TextEdit") && all.iter().any(|t| t.app == "Calculator"));
}

#[test]
fn by_default_only_background_tasks_are_chosen() {
    let chosen = select_real_tasks(&[], false).unwrap();
    assert!(!chosen.is_empty());
    assert!(chosen.iter().all(|t| !t.foreground), "{:?}", chosen.iter().map(|t| t.id).collect::<Vec<_>>());
    // with the flag, everything
    assert_eq!(select_real_tasks(&[], true).unwrap().len(), real_tasks().len());
}

#[test]
fn naming_a_task_that_needs_the_front_is_refused_without_the_flag() {
    let fg = real_tasks().into_iter().find(|t| t.foreground).unwrap();
    let e = select_real_tasks(&[fg.id.to_string()], false).unwrap_err();
    assert!(e.contains("--allow-foreground") && e.contains(fg.id), "{e}");
    assert_eq!(select_real_tasks(&[fg.id.to_string()], true).unwrap().len(), 1);
    // mixing: one background and one foreground task, still refused as a whole (nothing runs)
    let bg = real_tasks().into_iter().find(|t| !t.foreground).unwrap();
    assert!(select_real_tasks(&[bg.id.to_string(), fg.id.to_string()], false).is_err());
    // an unknown id names the known ones
    let e = select_real_tasks(&["nope".to_string()], true).unwrap_err();
    assert!(e.contains("nope") && e.contains(bg.id), "{e}");
}

#[test]
fn a_background_task_is_never_offered_a_tool_that_takes_the_front() {
    for t in real_tasks().iter().filter(|t| !t.foreground) {
        for tool in t.tools {
            assert!(!FOREGROUND_TOOLS.contains(tool), "{} offers {tool}", t.id);
        }
    }
    // and no task, foreground or not, may take the front on purpose or quit an app: `activate_app` interrupts the person
    for t in real_tasks() {
        assert!(!t.tools.contains(&"activate_app") && !t.tools.contains(&"quit_app"), "{}", t.id);
    }
    // and the foreground tools are exactly the ones whose own docs say they need the app in front or bring it there
    for must in ["activate_app", "click_at", "press_key", "hover", "drag"] {
        assert!(FOREGROUND_TOOLS.contains(&must), "{must}");
    }
    // every tool a task names exists in the native tool list
    let mut b = Local(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])));
    let list = deskhand_eval::llm::tool_definitions(&mut b).unwrap();
    for t in real_tasks() {
        for tool in t.tools {
            assert!(list.iter().any(|d| d.name == *tool), "{} names unknown tool {tool}", t.id);
        }
    }
}

#[test]
fn a_run_in_ci_is_refused_by_either_of_the_variables_ci_systems_set() {
    assert!(refuse_in_ci(|_| None).is_ok());
    for var in ["CI", "GITHUB_ACTIONS"] {
        let e = refuse_in_ci(|n| (n == var).then(|| "true".to_string())).unwrap_err();
        assert!(e.contains("CI"), "{e}");
    }
    // an empty value or "false" is not a CI system
    assert!(refuse_in_ci(|n| (n == "CI").then(String::new)).is_ok());
    assert!(refuse_in_ci(|n| (n == "CI").then(|| "false".into())).is_ok());
}

#[test]
fn the_runner_offers_only_the_tasks_tools_and_judges_the_final_state() {
    let task = real_tasks().into_iter().find(|t| t.id == "textedit-type").unwrap();
    let text = "deskhand eval line 1";
    let mock = MockAnthropic::start(vec![
        tool_turn(&[("toolu_1", "read_tree", json!({"app": "TextEdit"}))], 100, 10),
        tool_turn(&[("toolu_2", "append_text", json!({"app": "TextEdit", "role": "TextArea", "text": text}))], 120, 10),
        text_turn("DONE", 130, 2),
    ]);
    let mut cfg = LlmConfig::new(&mock.url);
    cfg.retry_backoff_ms = 0;
    let mut agent = LlmAgent::new(ApiKey::new(KEY).unwrap(), cfg);
    let mut b = Local(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])));
    let recs = run_real_apps(&mut b, &mut agent, std::slice::from_ref(&task), false);
    assert_eq!(recs.len(), 1);
    assert!(recs[0].success, "{:?}", recs[0]);
    assert_eq!(recs[0].steps, 2);
    assert_eq!(recs[0].task, "textedit-type");
    let body: serde_json::Value = serde_json::from_str(&mock.requests()[0].body).unwrap();
    let names: Vec<_> = body["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    let mut want: Vec<_> = task.tools.iter().map(|s| s.to_string()).collect();
    let mut got = names.clone();
    want.sort();
    got.sort();
    assert_eq!(got, want);
    assert!(body["messages"][0]["content"].as_str().unwrap().contains("TextEdit"));
    assert!(body["messages"][0]["content"].as_str().unwrap().contains("never activate"), "background tasks say so");
}

#[test]
fn a_model_that_claims_done_without_the_text_in_the_app_fails() {
    let task = real_tasks().into_iter().find(|t| t.id == "textedit-type").unwrap();
    let mock = MockAnthropic::start(vec![text_turn("DONE", 1, 1)]);
    let mut cfg = LlmConfig::new(&mock.url);
    cfg.retry_backoff_ms = 0;
    let mut agent = LlmAgent::new(ApiKey::new(KEY).unwrap(), cfg);
    let mut b = Local(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])));
    assert!(!run_real_apps(&mut b, &mut agent, &[task], false)[0].success);
}
