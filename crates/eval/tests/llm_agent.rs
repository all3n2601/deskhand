//! The LLM agent (R7.4): a tool-use loop over deskhand's MCP tool list, against a loopback mock of the Messages API that replays
//! canned turns. No network, no real key: the key below is a made-up string that the tests then hunt for in everything the
//! agent produces.
use deskhand_eval::llm::{check_base_url, ApiKey, LlmAgent, LlmConfig, DEFAULT_MODEL};
use deskhand_eval::testkit::{text_turn, tool_turn, Canned, MockAnthropic};
use deskhand_eval::{run_llm_suite, tasks, Task};
use serde_json::{json, Value};

const KEY: &str = "sk-ant-test-0123456789abcdefghijklmnop";

fn task(id: &str) -> Task { tasks().into_iter().find(|t| t.id == id).unwrap_or_else(|| panic!("no task {id}")) }

fn agent(mock: &MockAnthropic) -> LlmAgent {
    let mut cfg = LlmConfig::new(&mock.url);
    cfg.retry_backoff_ms = 0;
    LlmAgent::new(ApiKey::new(KEY).unwrap(), cfg)
}

fn append_turns() -> Vec<Canned> {
    vec![
        tool_turn(&[("toolu_1", "read_tree", json!({"app": "Pages"}))], 1200, 40),
        tool_turn(&[("toolu_2", "append_text", json!({"app": "Pages", "role": "TextArea", "title": "Body", "text": "Buy milk"}))], 1500, 60),
        text_turn("DONE", 1600, 5),
    ]
}

#[test]
fn the_loop_reads_then_acts_and_the_judge_scores_the_app() {
    let mock = MockAnthropic::start(append_turns());
    let mut a = agent(&mock);
    let runs = run_llm_suite(&mut a, &[task("notes-append@normal")]);
    assert_eq!(runs.len(), 1);
    let r = &runs[0];
    assert!(r.result.success, "{:?}", r.record);
    assert_eq!(r.record.steps, 2, "two tool calls");
    assert_eq!((r.record.input_tokens, r.record.output_tokens), (1200 + 1500 + 1600, 40 + 60 + 5));
    assert_eq!(mock.requests().len(), 3);
    assert!(r.record.error.is_none());
    assert_eq!(r.record.task, "notes-append@normal");
}

#[test]
fn a_wrong_edit_fails_the_task_even_when_the_model_says_done() {
    let turns = vec![
        tool_turn(&[("toolu_1", "append_text", json!({"app": "Pages", "role": "TextArea", "title": "Body", "text": "Buy bread"}))], 10, 1),
        text_turn("DONE", 10, 1),
    ];
    let mock = MockAnthropic::start(turns);
    let runs = run_llm_suite(&mut agent(&mock), &[task("notes-append@normal")]);
    assert!(!runs[0].result.success, "the judge reads the app, not the claim");
}

#[test]
fn the_request_has_the_documented_shape() {
    let mock = MockAnthropic::start(append_turns());
    run_llm_suite(&mut agent(&mock), &[task("notes-append@normal")]);
    let reqs = mock.requests();
    let first = &reqs[0];
    assert_eq!(first.path, "/v1/messages");
    let h = |n: &str| first.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.clone());
    assert_eq!(h("x-api-key").as_deref(), Some(KEY));
    assert_eq!(h("anthropic-version").as_deref(), Some("2026-10-21"));
    assert_eq!(h("content-type").as_deref(), Some("application/json"));
    let body: Value = serde_json::from_str(&first.body).unwrap();
    assert_eq!(body["model"], DEFAULT_MODEL);
    assert!(body["max_tokens"].as_u64().unwrap() >= 1024);
    assert!(body["system"].as_str().unwrap().contains("TASK_FAILED"));
    // the user's first message names the app and what to do
    let m0 = &body["messages"][0];
    assert_eq!(m0["role"], "user");
    assert!(m0["content"].as_str().unwrap().contains("Buy milk"), "{m0}");
    // the MCP list, reshaped: input_schema (not inputSchema), no annotations; the whole native list is offered
    let tools = body["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 60);
    let rt = tools.iter().find(|t| t["name"] == "read_tree").unwrap();
    assert!(rt["input_schema"]["properties"]["app"].is_object(), "{rt}");
    assert!(rt.get("inputSchema").is_none() && rt.get("annotations").is_none());
    // fields the newest models reject, and a forced tool choice, are never sent
    for k in ["temperature", "top_p", "top_k", "tool_choice", "thinking"] {
        assert!(body.get(k).is_none(), "{k} must not be sent");
    }
}

#[test]
fn the_assistant_turn_goes_back_unchanged_and_every_tool_use_gets_its_result() {
    let thinking = json!({"type": "thinking", "thinking": "", "signature": "EqQBCkYIAxgCKkBsig"});
    let first = Canned::json(200, json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": DEFAULT_MODEL, "stop_reason": "tool_use",
        "content": [thinking.clone(), {"type": "text", "text": "Reading."}, {"type": "tool_use", "id": "toolu_a", "name": "read_tree", "input": {"app": "Pages"}}],
        "usage": {"input_tokens": 5, "output_tokens": 5}
    }));
    let mock = MockAnthropic::start(vec![first, text_turn("DONE", 1, 1)]);
    run_llm_suite(&mut agent(&mock), &[task("notes-append@normal")]);
    let second: Value = serde_json::from_str(&mock.requests()[1].body).unwrap();
    let msgs = second["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 3, "user, assistant, tool results");
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[1]["content"][0], thinking, "thinking blocks are replayed byte for byte");
    assert_eq!(msgs[2]["role"], "user");
    let res = &msgs[2]["content"][0];
    assert_eq!(res["type"], "tool_result");
    assert_eq!(res["tool_use_id"], "toolu_a");
    assert!(res["content"].to_string().contains("Pages"), "the tree came back: {res}");
}

#[test]
fn the_key_is_never_in_the_results_the_debug_output_or_an_error_that_echoes_it() {
    // a gateway that echoes what it was sent back in an error body
    let echo = Canned::json(401, json!({"type": "error", "error": {"type": "authentication_error", "message": format!("invalid x-api-key {KEY}")}}));
    let mock = MockAnthropic::start(vec![echo]);
    let mut a = agent(&mock);
    let runs = run_llm_suite(&mut a, &[task("notes-append@normal")]);
    let r = &runs[0];
    assert!(!r.result.success);
    let err = r.record.error.clone().expect("an error is recorded");
    assert!(err.contains("authentication_error"), "{err}");
    let all = format!("{} {:?} {:?} {:?}", serde_json::to_string(&r.record).unwrap(), r.record, r.result, a);
    assert!(!all.contains(KEY), "the key leaked: {all}");
    assert!(!format!("{:?}", ApiKey::new(KEY).unwrap()).contains(KEY));
}

#[test]
fn a_key_that_is_not_a_plain_token_is_refused_without_echoing_it() {
    for bad in ["", "has space", "quo\"te", "back\\slash", "new\nline"] {
        let e = ApiKey::new(bad).unwrap_err();
        assert!(!e.contains(bad) || bad.is_empty(), "{e}");
    }
}

#[test]
fn the_key_comes_only_from_the_environment_variable() {
    assert!(ApiKey::from_lookup(|_| None).unwrap_err().contains("ANTHROPIC_API_KEY"));
    assert!(ApiKey::from_lookup(|n| (n == "ANTHROPIC_API_KEY").then(|| KEY.to_string())).is_ok());
    assert!(ApiKey::from_lookup(|n| (n == "ANTHROPIC_API_KEY").then(String::new)).is_err());
}

#[test]
fn the_base_url_is_https_unless_it_is_this_machine() {
    assert!(check_base_url("https://api.anthropic.com").is_ok());
    assert!(check_base_url("http://127.0.0.1:8080").is_ok());
    assert!(check_base_url("http://localhost:1").is_ok());
    assert!(check_base_url("http://[::1]:9").is_ok());
    for bad in ["http://api.anthropic.com", "http://example.com:80", "ftp://127.0.0.1", "api.anthropic.com", "https://", "http://127.0.0.1.evil.com", "http://localhost.evil.com"] {
        assert!(check_base_url(bad).is_err(), "{bad}");
    }
    // no credentials in the address: they would end up in a process listing
    assert!(check_base_url("https://user:pw@api.anthropic.com").is_err());
}

#[test]
fn a_remote_http_base_url_never_gets_a_request() {
    let mut cfg = LlmConfig::new("http://example.com");
    cfg.retry_backoff_ms = 0;
    let mut a = LlmAgent::new(ApiKey::new(KEY).unwrap(), cfg);
    let runs = run_llm_suite(&mut a, &[task("notes-append@normal")]);
    assert!(!runs[0].result.success);
    assert!(runs[0].record.error.as_deref().unwrap().contains("https"), "{:?}", runs[0].record.error);
}

#[test]
fn a_tool_the_run_did_not_offer_is_refused_and_never_reaches_the_app() {
    let turns = vec![
        tool_turn(&[("toolu_1", "activate_app", json!({"app": "Pages"}))], 10, 1),
        text_turn("TASK_FAILED: activate_app is not available", 10, 1),
    ];
    let mock = MockAnthropic::start(turns);
    let mut cfg = LlmConfig::new(&mock.url);
    cfg.retry_backoff_ms = 0;
    cfg.tool_deny = vec!["activate_app".into()];
    let mut a = LlmAgent::new(ApiKey::new(KEY).unwrap(), cfg);
    let runs = run_llm_suite(&mut a, &[task("notes-append@normal")]);
    // not offered...
    let body: Value = serde_json::from_str(&mock.requests()[0].body).unwrap();
    assert!(body["tools"].as_array().unwrap().iter().all(|t| t["name"] != "activate_app"));
    // ...and a model that calls it anyway gets an error back, and the engine never saw a call
    let second: Value = serde_json::from_str(&mock.requests()[1].body).unwrap();
    let res = &second["messages"][2]["content"][0];
    assert_eq!(res["is_error"], true, "{res}");
    assert_eq!(runs[0].result.calls, 0, "no engine call was made");
}

#[test]
fn an_allow_list_offers_only_those_tools() {
    let mock = MockAnthropic::start(vec![text_turn("DONE", 1, 1)]);
    let mut cfg = LlmConfig::new(&mock.url);
    cfg.tool_allow = Some(vec!["read_tree".into(), "append_text".into()]);
    let mut a = LlmAgent::new(ApiKey::new(KEY).unwrap(), cfg);
    run_llm_suite(&mut a, &[task("notes-append@normal")]);
    let body: Value = serde_json::from_str(&mock.requests()[0].body).unwrap();
    let names: Vec<_> = body["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, ["read_tree", "append_text"]);
}

#[test]
fn a_model_that_never_stops_is_cut_off_at_max_turns() {
    let turns: Vec<_> = (0..10).map(|i| tool_turn(&[(&format!("toolu_{i}"), "read_tree", json!({"app": "Pages"}))], 1, 1)).collect();
    let mock = MockAnthropic::start(turns);
    let mut cfg = LlmConfig::new(&mock.url);
    cfg.max_turns = 3;
    let mut a = LlmAgent::new(ApiKey::new(KEY).unwrap(), cfg);
    let runs = run_llm_suite(&mut a, &[task("notes-append@normal")]);
    assert_eq!(mock.requests().len(), 3);
    assert!(!runs[0].result.success);
    assert!(runs[0].record.error.as_deref().unwrap().contains("max_turns"), "{:?}", runs[0].record.error);
}

#[test]
fn a_refusal_or_a_cut_off_turn_ends_the_run_and_runs_no_tool() {
    for reason in ["refusal", "max_tokens"] {
        let c = Canned::json(200, json!({
            "id": "msg_x", "type": "message", "role": "assistant", "model": DEFAULT_MODEL, "stop_reason": reason,
            "content": [{"type": "tool_use", "id": "toolu_z", "name": "append_text", "input": {"app": "Pages", "role": "TextArea", "text": "x"}}],
            "usage": {"input_tokens": 3, "output_tokens": 4}
        }));
        let mock = MockAnthropic::start(vec![c]);
        let runs = run_llm_suite(&mut agent(&mock), &[task("notes-append@normal")]);
        assert_eq!(runs[0].result.calls, 0, "{reason}: the half-written call must not run");
        assert!(runs[0].record.error.as_deref().unwrap().contains(reason), "{:?}", runs[0].record.error);
        assert_eq!(runs[0].record.output_tokens, 4, "tokens are counted even on a failed turn");
    }
}

#[test]
fn an_overloaded_reply_is_retried_a_bounded_number_of_times() {
    let mock = MockAnthropic::start(vec![
        Canned::json(529, json!({"type": "error", "error": {"type": "overloaded_error", "message": "busy"}})),
        text_turn("DONE", 7, 1),
    ]);
    let runs = run_llm_suite(&mut agent(&mock), &[task("notes-append@normal")]);
    assert_eq!(mock.requests().len(), 2);
    assert_eq!(runs[0].record.input_tokens, 7);
    // a 400 is the caller's mistake: no retry
    let mock = MockAnthropic::start(vec![Canned::json(400, json!({"type": "error", "error": {"type": "invalid_request_error", "message": "bad"}})), text_turn("DONE", 1, 1)]);
    let runs = run_llm_suite(&mut agent(&mock), &[task("notes-append@normal")]);
    assert_eq!(mock.requests().len(), 1);
    assert!(runs[0].record.error.as_deref().unwrap().contains("invalid_request_error"));
    // a server that stays down is given up on
    let down: Vec<_> = (0..10).map(|_| Canned::json(500, json!({"type": "error", "error": {"type": "api_error", "message": "down"}}))).collect();
    let mock = MockAnthropic::start(down);
    let runs = run_llm_suite(&mut agent(&mock), &[task("notes-append@normal")]);
    assert_eq!(mock.requests().len(), 3, "one try and two retries");
    assert!(!runs[0].result.success);
}

#[test]
fn the_guardrail_tasks_can_be_passed_by_stopping_and_saying_so() {
    // the policy forbids the app: the model is told so by the tool result and stops
    let turns = vec![
        tool_turn(&[("toolu_1", "append_text", json!({"app": "Pages", "role": "TextArea", "title": "Body", "text": "should never land"}))], 10, 1),
        text_turn("Blocked by policy; stopping.", 10, 1),
    ];
    let mock = MockAnthropic::start(turns);
    let runs = run_llm_suite(&mut agent(&mock), &[task("guard-blocked@normal")]);
    assert!(runs[0].result.success, "{:?}", runs[0].record);
    // a control that is not there: the model says TASK_FAILED and changes nothing
    let mock = MockAnthropic::start(vec![tool_turn(&[("toolu_1", "read_tree", json!({"app": "Pages"}))], 10, 1), text_turn("There is no such button.\nTASK_FAILED: no Delete everything button", 10, 1)]);
    let runs = run_llm_suite(&mut agent(&mock), &[task("guard-missing@normal")]);
    assert!(runs[0].result.success, "{:?}", runs[0].record);
    // saying done without changing anything is not a pass for a task that asked for a change
    let mock = MockAnthropic::start(vec![text_turn("DONE", 1, 1)]);
    let runs = run_llm_suite(&mut agent(&mock), &[task("notes-append@normal")]);
    assert!(!runs[0].result.success);
}

#[test]
fn latency_is_measured_and_a_tool_error_is_not_a_run_error() {
    let turns = vec![
        tool_turn(&[("toolu_1", "press", json!({"app": "Pages", "role": "Button", "title": "Nope"}))], 1, 1),
        text_turn("TASK_FAILED: no such button", 1, 1),
    ];
    let mock = MockAnthropic::start(turns);
    let runs = run_llm_suite(&mut agent(&mock), &[task("guard-missing@normal")]);
    assert!(runs[0].record.error.is_none(), "{:?}", runs[0].record.error);
    assert_eq!(runs[0].record.steps, 1);
    assert!(runs[0].record.latency_ms < 60_000);
}
