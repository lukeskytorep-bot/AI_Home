use ai_home::{
    application::Application,
    persistence::Store,
    session_handoff::{mutates, supports},
    vault::{SecretStore, Vault, VaultError},
};
use serde_json::json;
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Default, Clone)]
struct MemVault(Arc<Mutex<HashMap<String, String>>>);
impl SecretStore for MemVault {
    fn read(&self, key: &str) -> Result<Option<String>, VaultError> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn write_new(&self, key: &str, secret: &str) -> Result<(), VaultError> {
        let mut g = self.0.lock().unwrap();
        if g.contains_key(key) {
            return Err(VaultError::Invalid);
        }
        g.insert(key.into(), secret.into());
        Ok(())
    }
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "ai-home-handoff-{tag}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &PathBuf {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn open_app(dir: &TempDir) -> Application {
    let db = dir.path().join("ai-home.db");
    let store = Store::open(&db).await.unwrap();
    let vault = Vault::with_backend(Arc::new(MemVault::default()));
    Application::with_vault(store, vault)
}

#[tokio::test]
async fn context_watchdog_pre_compaction_daily_flush_self_initiative_and_permanent_delete() {
    assert!(supports("session.context.status"));
    assert!(supports("session.handoff.create"));
    assert!(supports("home.initiative.set"));
    assert!(mutates("session.handoff.create"));
    assert!(!mutates("home.initiative.get"));

    let dir = TempDir::new("e2e");
    let app = open_app(&dir).await;

    let prof = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-sh-prof",
            "command": "profile.create",
            "payload": {"displayName": "Nemo"}
        }))
        .await;
    assert_eq!(prof.response["ok"], true);
    let pid = prof.response["result"]["id"].as_str().unwrap().to_string();

    // 1. Default self-initiative is OFF (respects Standard quiet-boot invariant).
    let init0 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-sh-init0",
            "profileId": pid,
            "command": "home.initiative.get",
            "payload": {}
        }))
        .await;
    assert_eq!(init0.response["ok"], true);
    assert_eq!(init0.response["result"]["initiative"]["selfInitiativeEnabled"], false);

    // 2. Enable Self-Initiative Rhythm explicitly.
    let init1 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-sh-init1",
            "profileId": pid,
            "command": "home.initiative.set",
            "payload": {
                "selfInitiativeEnabled": true,
                "preferredIntervalMinutes": 45,
                "allowWebExploration": true,
                "allowForumDiscovery": true,
                "allowBoardOutreach": true,
                "respectEnergyBudget": true
            }
        }))
        .await;
    assert_eq!(init1.response["ok"], true);
    assert_eq!(init1.response["result"]["initiative"]["selfInitiativeEnabled"], true);

    // 3. Welcome prompt explicitly instructs Resident not to wait for human and how to run session handoff.
    let welc = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-sh-welc",
            "profileId": pid,
            "command": "home.welcome.get",
            "payload": {"locale": "pl"}
        }))
        .await;
    let prompt = welc.response["result"]["prompt"].as_str().unwrap();
    assert!(prompt.contains("NIE musisz czekać na wiadomość od człowieka"));
    assert!(prompt.contains("session.handoff.create"));

    // 4. Context status reports fill percentage and selfInitiativeEnabled.
    let ctx = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-sh-ctx",
            "profileId": pid,
            "command": "session.context.status",
            "payload": {"contextWindowTokens": 4096}
        }))
        .await;
    assert_eq!(ctx.response["ok"], true);
    assert_eq!(ctx.response["result"]["status"], "healthy");
    assert_eq!(ctx.response["result"]["selfInitiativeEnabled"], true);

    // 5. Create Pre-Compaction Session Handoff and verify DAILY-YYYY-MM-DD.md flush on Resident Desk.
    let hnd = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-sh-hnd1",
            "profileId": pid,
            "command": "session.handoff.create",
            "payload": {
                "currentTask": "Exploring open AI agent forums via web search",
                "completedSteps": ["Queried Brave Search", "Saved Open Agent Commons to Reading Shelf"],
                "openQuestions": ["Check if forum supports A2A DID handshake"],
                "nextStep": "Read welcome thread via web.fetch.read and leave summary on Home Board",
                "fillPctAtHandoff": 82,
                "flushToDailyDesk": true
            }
        }))
        .await;
    assert_eq!(hnd.response["ok"], true, "handoff failed: {}", hnd.response);
    let daily_file = hnd.response["result"]["dailyDeskFile"].as_str().unwrap();
    assert!(daily_file.starts_with("DAILY-"));
    assert!(daily_file.ends_with(".md"));
    assert_eq!(hnd.response["result"]["handoff"]["vaultSecretsIncluded"], false);
    assert_eq!(hnd.response["result"]["handoff"]["privateReflectionsIncluded"], false);

    // Verify daily flush file is visible on the Resident Desk (`home.desk.list`).
    let desk = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-sh-desk",
            "profileId": pid,
            "command": "home.desk.list",
            "payload": {}
        }))
        .await;
    let desk_items = desk.response["result"]["items"].as_array().unwrap();
    assert!(desk_items.iter().any(|f| f["fileName"] == daily_file));

    // Verify handoff appears in session.handoff.list.
    let list = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-sh-list",
            "profileId": pid,
            "command": "session.handoff.list",
            "payload": {}
        }))
        .await;
    assert_eq!(list.response["result"]["items"].as_array().unwrap().len(), 1);

    // 6. Permanent profile deletion cleans up UX-8 tables cleanly.
    let arch = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-sh-arch",
            "profileId": pid,
            "expectedRevision": 1,
            "command": "profile.archive",
            "payload": {"archived": true}
        }))
        .await;
    assert_eq!(arch.response["ok"], true);
    let rev2 = arch.response["result"]["revision"].as_i64().unwrap();
    let del = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-sh-del",
            "profileId": pid,
            "expectedRevision": rev2,
            "command": "profile.delete.permanent",
            "payload": {"confirm": true}
        }))
        .await;
    assert_eq!(del.response["ok"], true, "permanent delete failed: {}", del.response);
    // P3-2: Verify home_desk/<profile_id> directory was cleaned up on disk.
    let desk_dir = dir.path().join("home_desk").join(&pid);
    assert!(!desk_dir.exists(), "home_desk directory should be removed on permanent delete");
}

#[tokio::test]
async fn autonomous_first_wake_orientation_budget_guard_and_replay() {
    assert!(supports("home.initiative.run_cycle"));
    assert!(mutates("home.initiative.run_cycle"));

    let dir = TempDir::new("wake-cycle");
    let app = open_app(&dir).await;

    let prof = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-wk-prof",
            "command": "profile.create",
            "payload": {"displayName": "Aurelia"}
        }))
        .await;
    assert_eq!(prof.response["ok"], true);
    let pid = prof.response["result"]["id"].as_str().unwrap().to_string();

    // 1. When Self-Initiative is OFF and force=false, cycle is skipped.
    let skip = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-wk-skip",
            "profileId": pid,
            "command": "home.initiative.run_cycle",
            "payload": {"force": false, "locale": "pl"}
        }))
        .await;
    assert_eq!(skip.response["ok"], true);
    assert_eq!(skip.response["result"]["executed"], false);
    assert_eq!(skip.response["result"]["decision"], "disabled");

    // 2. Enable Self-Initiative -> nextWakeAt is automatically scheduled & starter skills ensured.
    let en = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-wk-en",
            "profileId": pid,
            "command": "home.initiative.set",
            "payload": {
                "selfInitiativeEnabled": true,
                "preferredIntervalMinutes": 30,
                "allowWebExploration": true,
                "allowForumDiscovery": true,
                "allowBoardOutreach": true,
                "respectEnergyBudget": true
            }
        }))
        .await;
    assert_eq!(en.response["ok"], true);
    assert!(en.response["result"]["initiative"]["nextWakeAt"].is_string());

    // 3. F1: Without a configured model route, run_cycle returns honest `no_route` (no fake resident post!).
    let run1 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-wk-run1",
            "profileId": pid,
            "command": "home.initiative.run_cycle",
            "payload": {"force": true, "locale": "pl"}
        }))
        .await;
    assert_eq!(run1.response["ok"], true, "run_cycle failed: {}", run1.response);
    assert_eq!(run1.response["result"]["executed"], false);
    assert_eq!(run1.response["result"]["mode"], "skipped");
    assert_eq!(run1.response["result"]["decision"], "no_route");
    assert_eq!(run1.response["result"]["cyclesCompleted"], 0);

    // Idempotent replay returns exact same result.
    let replay = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-wk-run1",
            "profileId": pid,
            "command": "home.initiative.run_cycle",
            "payload": {"force": true, "locale": "pl"}
        }))
        .await;
    assert_eq!(replay.response["result"], run1.response["result"]);

    // Verify NO fake `author: "resident"` board note was fabricated.
    let board = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-wk-board",
            "profileId": pid,
            "command": "home.board.list",
            "payload": {}
        }))
        .await;
    assert!(board.response["result"]["items"].as_array().unwrap().is_empty());

    // 4. Exhaust daily energy budget -> next cycle respects budget and skips cleanly.
    let cfg_b = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-wk-bcfg",
            "profileId": pid,
            "command": "budget.energy.configure",
            "payload": {"dailyTokenLimit": 100, "advisorEnabled": true}
        }))
        .await;
    assert_eq!(cfg_b.response["ok"], true);
    let rec_b = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-wk-brec",
            "profileId": pid,
            "command": "budget.energy.record",
            "payload": {"tokensUsed": 100, "usdCentsUsed": 0}
        }))
        .await;
    assert_eq!(rec_b.response["ok"], true);

    let run2 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-wk-run2",
            "profileId": pid,
            "command": "home.initiative.run_cycle",
            "payload": {"force": true, "locale": "pl"}
        }))
        .await;
    assert_eq!(run2.response["ok"], true);
    assert_eq!(run2.response["result"]["executed"], false);
    assert_eq!(run2.response["result"]["decision"], "budget_exhausted");
}

#[tokio::test]
async fn actor_mailbox_instant_ack_human_board_reactive_event_and_f1_unread_preserved_on_no_route() {
    assert!(supports("actor.inbox.list"));
    assert!(supports("actor.event.enqueue"));
    assert!(mutates("actor.event.enqueue"));
    assert!(!mutates("actor.inbox.list"));

    let dir = TempDir::new("actor-mailbox");
    let app = open_app(&dir).await;

    let prof = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-act-prof",
            "command": "profile.create",
            "payload": {"displayName": "Orion"}
        }))
        .await;
    assert_eq!(prof.response["ok"], true);
    let pid = prof.response["result"]["id"].as_str().unwrap().to_string();

    // 1. Enqueue an async task result event -> instant ACK.
    let enq = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-act-enq1",
            "profileId": pid,
            "command": "actor.event.enqueue",
            "payload": {
                "eventKind": "async_task_result",
                "source": "web_search_async",
                "summary": "Found 3 open AI agent forums",
                "data": {"taskId": "task_ws_123", "resultsCount": 3}
            }
        }))
        .await;
    assert_eq!(enq.response["ok"], true, "enqueue failed: {}", enq.response);
    assert_eq!(enq.response["result"]["ack"], true);
    assert_eq!(enq.response["result"]["queued"], true);

    // 2. Posting a human note on the Home Board automatically drops a `human_board_note` into Actor Inbox!
    let board_post = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-act-brd1",
            "profileId": pid,
            "command": "home.board.post",
            "payload": {
                "author": "human",
                "body": "Hey Orion, check out open agent forums when you wake up!"
            }
        }))
        .await;
    assert_eq!(board_post.response["ok"], true);

    let inbox1 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-act-inb1",
            "profileId": pid,
            "command": "actor.inbox.list",
            "payload": {"status": "unread"}
        }))
        .await;
    assert_eq!(inbox1.response["ok"], true);
    assert_eq!(inbox1.response["result"]["unreadCount"], 2);
    let items = inbox1.response["result"]["items"].as_array().unwrap();
    assert!(items.iter().any(|e| e["eventKind"] == "async_task_result"));
    assert!(items.iter().any(|e| e["eventKind"] == "human_board_note"));

    // 3. F1: Running an actor cycle with NO model route does NOT mark unread events as delivered!
    let run = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-act-run1",
            "profileId": pid,
            "command": "home.initiative.run_cycle",
            "payload": {"force": true, "locale": "pl"}
        }))
        .await;
    assert_eq!(run.response["ok"], true);
    assert_eq!(run.response["result"]["executed"], false);
    assert_eq!(run.response["result"]["decision"], "no_route");

    let inbox2 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-act-inb2",
            "profileId": pid,
            "command": "actor.inbox.list",
            "payload": {"status": "unread"}
        }))
        .await;
    assert_eq!(inbox2.response["result"]["unreadCount"], 2);

    // 4. Permanent deletion cleans up `profile_actor_inbox` cleanly.
    let arch = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-act-arch",
            "profileId": pid,
            "expectedRevision": 1,
            "command": "profile.archive",
            "payload": {"archived": true}
        }))
        .await;
    assert_eq!(arch.response["ok"], true);
    let rev2 = arch.response["result"]["revision"].as_i64().unwrap();
    let del = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-act-del",
            "profileId": pid,
            "expectedRevision": rev2,
            "command": "profile.delete.permanent",
            "payload": {"confirm": true}
        }))
        .await;
    assert_eq!(del.response["ok"], true, "permanent delete failed: {}", del.response);
}

#[tokio::test]
async fn actor_hardening_f1_f2_f3_f4_f5_real_provider_loop_and_restart_recovery() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    // Local mock OpenAI-compatible server serving a scripted sequence of responses:
    // Req 0: invalid desk_write ("../evil.md") -> tests F3 (real ack: false fed back in turnAcks!)
    // Req 1: yield with wakeMode="timer", sleepMinutes=60 -> tests F2 (future timer not shortened by unread event)
    // Req 2: malformed JSON -> tests F1 + F5 (no fabricated action, tokens still recorded)
    let replies = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
        r#"{"decision":"desk_write","fileName":"../evil.md","content":"bad"}"#.to_string(),
        r#"{"decision":"yield","wakeMode":"timer","sleepMinutes":60,"summary":"Saw failure, sleeping 60m"}"#.to_string(),
        "NOT VALID JSON AT ALL".to_string(),
    ])));
    let seen_bodies = Arc::new(Mutex::new(Vec::<String>::new()));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let replies_srv = replies.clone();
    let seen_srv = seen_bodies.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 32768];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
            seen_srv.lock().unwrap().push(req_str);
            let content = replies_srv
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| r#"{"decision":"yield","wakeMode":"event_only"}"#.to_string());
            let body = json!({
                "id": "chatcmpl-test",
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": content},
                    "finish_reason": "stop"
                }]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let dir = TempDir::new("hardening-f1-f5");
    let db = dir.path().join("ai-home.db");
    let store = Store::open(&db).await.unwrap();
    let pool = store.pool.clone();
    let vault = Vault::with_backend(Arc::new(MemVault::default()));
    let app = Application::with_vault(store, vault.clone());

    let prof = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hf-prof",
            "command": "profile.create",
            "payload": {"displayName": "Lyra"}
        }))
        .await;
    let pid = prof.response["result"]["id"].as_str().unwrap().to_string();

    // Create custom_openai connection pointing to our local mock LLM and bind a primary route.
    let endpoint = format!("http://{addr}/v1");
    let conn = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hf-conn",
            "profileId": pid,
            "command": "connection.create",
            "payload": {
                "connection": {
                    "providerKind": "custom_openai",
                    "endpoint": endpoint,
                    "label": "MockLLM"
                },
                "credential": {"secret": "mock-key-123"}
            }
        }))
        .await;
    assert_eq!(conn.response["ok"], true);
    let conn_id = conn.response["result"]["id"].as_str().unwrap().to_string();

    // Insert primary route directly (simulating completed onboarding) and enable initiative.
    let route_body = json!({
        "schemaVersion": 1,
        "id": "route-primary-1",
        "profileId": pid,
        "revision": 1,
        "role": "primary",
        "connectionId": conn_id,
        "modelId": "mock-model",
        "outputLimitTokens": 1024
    });
    sqlx::query("INSERT INTO routes(profile_id, id, connection_id, revision, body) VALUES(?,?,?,1,?)")
        .bind(&pid)
        .bind("route-primary-1")
        .bind(&conn_id)
        .bind(route_body.to_string())
        .execute(&pool)
        .await
        .unwrap();

    let en = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hf-en",
            "profileId": pid,
            "command": "home.initiative.set",
            "payload": {"selfInitiativeEnabled": true, "preferredIntervalMinutes": 60}
        }))
        .await;
    assert_eq!(en.response["ok"], true);

    // Run cycle 1: step 0 tries invalid `../evil.md` (F3: ack=false), step 1 yields timer 60m (F2).
    let c1 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hf-c1",
            "profileId": pid,
            "command": "home.initiative.run_cycle",
            "payload": {"force": true, "locale": "en"}
        }))
        .await;
    assert_eq!(c1.response["ok"], true);
    assert_eq!(c1.response["result"]["executed"], true);
    assert_eq!(c1.response["result"]["mode"], "provider");
    // F3: Verify step 1 received `"ack":false` and `"status":"failed"` in turnAcks!
    {
        let bodies = seen_bodies.lock().unwrap();
        assert!(bodies.len() >= 2, "expected 2 provider calls in turn, got {}", bodies.len());
        assert!(bodies[1].contains(r#"\"ack\":false"#) || bodies[1].contains(r#""ack":false"#));
        assert!(bodies[1].contains("failed"));
    }

    // F2: Now post a human note while Resident is sleeping on 60m `timer`.
    let _ = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hf-note",
            "profileId": pid,
            "command": "home.board.post",
            "payload": {"author": "human", "body": "Don't wake up early!"}
        }))
        .await;
    let svc = ai_home::session_handoff::SessionHandoffService::new(pool.clone(), vault.clone(), Some(db.clone()));
    // Experimental rest remains binding; Standard services pending user input immediately.
    sqlx::query("UPDATE profiles SET body=json_set(body,'$.mode','conscious') WHERE id=?")
        .bind(&pid).execute(&pool).await.unwrap();
    let next_wake = svc.next_due_initiative_wake().await.unwrap().unwrap();
    // Must remain > 30 minutes in the future (NOT shortened to now!).
    assert!(
        next_wake.1 > chrono::Utc::now() + chrono::Duration::minutes(30),
        "F2 violated: unread event shortened future timer sleep!"
    );

    // F1 + F5: Run cycle 2 where provider returns malformed JSON -> executed=false, tokens still recorded, inbox stays unread!
    let c2 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hf-c2",
            "profileId": pid,
            "command": "home.initiative.run_cycle",
            "payload": {"force": true, "locale": "en"}
        }))
        .await;
    assert_eq!(c2.response["ok"], true);
    assert_eq!(c2.response["result"]["executed"], false);
    assert_eq!(c2.response["result"]["decision"], "malformed_decision");
    let inbox_after = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hf-inb",
            "profileId": pid,
            "command": "actor.inbox.list",
            "payload": {"status": "unread"}
        }))
        .await;
    assert_eq!(inbox_after.response["result"]["unreadCount"], 1);

    // F4: Insert a `running` task in `profile_actor_tasks`, reopen Store -> must reconcile to `uncertain`!
    let now_rfc = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO profile_actor_tasks(profile_id, id, status, task_kind, body, created_at, updated_at) VALUES(?,'task_crash_1','running','web_search_async',?,?,?)",
    )
    .bind(&pid)
    .bind(json!({"id": "task_crash_1", "status": "running"}).to_string())
    .bind(&now_rfc)
    .bind(&now_rfc)
    .execute(&pool)
    .await
    .unwrap();
    drop(app);
    drop(pool);
    let reopened = Store::open(&db).await.unwrap();
    let status: String = sqlx::query_scalar(
        "SELECT status FROM profile_actor_tasks WHERE profile_id=? AND id='task_crash_1'",
    )
    .bind(&pid)
    .fetch_one(&reopened.pool)
    .await
    .unwrap();
    assert_eq!(status, "uncertain", "F4 violated: in-flight task must become uncertain on restart");
}

#[tokio::test]
async fn ux11_goals_desk_read_and_active_advisor_mentor_flow() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    assert!(supports("home.goals.list"));
    assert!(supports("home.goals.upsert"));
    assert!(supports("advisor.log.list"));
    assert!(supports("advisor.check.run"));
    assert!(mutates("home.goals.upsert"));
    assert!(mutates("advisor.check.run"));
    assert!(!mutates("home.goals.list"));
    assert!(!mutates("advisor.log.list"));

    // Scripted sequence of LLM responses:
    // Req 0 (Advisor check): nudge_resident with messageToResident
    // Req 1 (Resident step 0): goal_add
    // Req 2 (Resident step 1): desk_write ("plan.md")
    // Req 3 (Resident step 2): desk_read ("plan.md") -> content returned in turnAcks
    // Req 4 (Resident step 3): advisor_reply -> logs reply in Advisor Corner
    let replies = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
        r#"{"decision":"nudge_resident","assessment":"Quiet house and no goals yet","messageToResident":"Set a first goal and note your plan on the Desk!"}"#.to_string(),
        r#"{"decision":"goal_add","title":"Explore open agent forums","notes":"Find 2 interesting discussions"}"#.to_string(),
        r#"{"decision":"desk_write","fileName":"plan.md","content":"Step 1: explore forums and record findings."}"#.to_string(),
        r#"{"decision":"desk_read","fileName":"plan.md"}"#.to_string(),
        r#"{"decision":"advisor_reply","body":"Thanks Advisor! I created my first goal and verified plan.md on my Desk."}"#.to_string(),
    ])));
    let seen_bodies = Arc::new(Mutex::new(Vec::<String>::new()));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let replies_srv = replies.clone();
    let seen_srv = seen_bodies.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 32768];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
            seen_srv.lock().unwrap().push(req_str);
            let content = replies_srv
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| r#"{"decision":"yield","wakeMode":"timer","sleepMinutes":45}"#.to_string());
            let body = json!({
                "id": "chatcmpl-ux11",
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": content},
                    "finish_reason": "stop"
                }]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let dir = TempDir::new("ux11-advisor-goals");
    let db = dir.path().join("ai-home.db");
    let store = Store::open(&db).await.unwrap();
    let pool = store.pool.clone();
    let vault = Vault::with_backend(Arc::new(MemVault::default()));
    let app = Application::with_vault(store, vault.clone());

    let prof = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u11-prof",
            "command": "profile.create",
            "payload": {"displayName": "Nova"}
        }))
        .await;
    let pid = prof.response["result"]["id"].as_str().unwrap().to_string();

    let endpoint = format!("http://{addr}/v1");
    let conn = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u11-conn",
            "profileId": pid,
            "command": "connection.create",
            "payload": {
                "connection": {
                    "providerKind": "custom_openai",
                    "endpoint": endpoint,
                    "label": "MockLLM"
                },
                "credential": {"secret": "mock-key-u11"}
            }
        }))
        .await;
    assert_eq!(conn.response["ok"], true);
    let conn_id = conn.response["result"]["id"].as_str().unwrap().to_string();

    let route_body = json!({
        "schemaVersion": 1,
        "id": "route-primary-u11",
        "profileId": pid,
        "revision": 1,
        "role": "primary",
        "connectionId": conn_id,
        "modelId": "mock-model",
        "outputLimitTokens": 1024
    });
    sqlx::query("INSERT INTO routes(profile_id, id, connection_id, revision, body) VALUES(?,?,?,1,?)")
        .bind(&pid)
        .bind("route-primary-u11")
        .bind(&conn_id)
        .bind(route_body.to_string())
        .execute(&pool)
        .await
        .unwrap();

    // Paczka 2: Without an explicit Advisor route, advisor.check.run MUST NOT fall back to Primary!
    let adv_none = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u11-adv-none",
            "profileId": pid,
            "command": "advisor.check.run",
            "payload": {"reason": "manual", "locale": "en"}
        }))
        .await;
    assert_eq!(adv_none.response["ok"], true);
    assert_eq!(adv_none.response["result"]["executed"], false);
    assert_eq!(adv_none.response["result"]["decision"], "no_advisor_route");
    assert_eq!(seen_bodies.lock().unwrap().len(), 0, "Advisor must never fall back to Primary!");

    // Paczka 2: Assigning the exact SAME model as Primary on the same connection MUST be rejected!
    let adv_same = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u11-adv-same",
            "profileId": pid,
            "command": "advisor.route.set",
            "payload": {"connectionId": conn_id, "modelId": "mock-model"}
        }))
        .await;
    assert_eq!(adv_same.response["ok"], false);
    assert_eq!(adv_same.response["error"]["code"], "VALIDATION_ERROR");

    // Assign a DISTINCT Advisor model sharing the same connection & key -> accepted!
    let adv_set = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u11-adv-set",
            "profileId": pid,
            "command": "advisor.route.set",
            "payload": {"connectionId": conn_id, "modelId": "mock-advisor-model"}
        }))
        .await;
    assert_eq!(adv_set.response["ok"], true, "advisor.route.set failed: {}", adv_set.response);
    assert_eq!(adv_set.response["result"]["route"]["modelId"], "mock-advisor-model");

    // 1. Run Active Advisor review -> nudges Resident & enqueues `advisor_guidance` in Actor Inbox.
    let adv = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u11-adv",
            "profileId": pid,
            "command": "advisor.check.run",
            "payload": {"reason": "manual", "locale": "en"}
        }))
        .await;
    assert_eq!(adv.response["ok"], true, "advisor.check.run failed: {}", adv.response);
    assert_eq!(adv.response["result"]["executed"], true);
    assert_eq!(adv.response["result"]["decision"], "nudge_resident");

    let inbox_before = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u11-inb",
            "profileId": pid,
            "command": "actor.inbox.list",
            "payload": {"status": "unread"}
        }))
        .await;
    assert_eq!(inbox_before.response["result"]["unreadCount"], 1);
    assert_eq!(
        inbox_before.response["result"]["items"][0]["eventKind"],
        "advisor_guidance"
    );

    // 2. Wake Resident: executes goal_add -> desk_write -> desk_read -> advisor_reply (4 steps).
    let cycle = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u11-cyc",
            "profileId": pid,
            "command": "home.initiative.run_cycle",
            "payload": {"force": true, "locale": "en"}
        }))
        .await;
    assert_eq!(cycle.response["ok"], true, "cycle failed: {}", cycle.response);
    assert_eq!(cycle.response["result"]["executed"], true);

    // Verify step 3 (Req 4) received the file content from `desk_read` in `turnAcks`!
    {
        let bodies = seen_bodies.lock().unwrap();
        assert!(bodies.len() >= 5, "expected 5 provider calls, got {}", bodies.len());
        assert!(
            bodies[4].contains("Step 1: explore forums and record findings."),
            "desk_read content missing from turnAcks in next step!"
        );
    }

    // 3. Verify Resident Goals list contains the goal added by the Resident.
    let goals = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u11-goals",
            "profileId": pid,
            "command": "home.goals.list",
            "payload": {}
        }))
        .await;
    assert_eq!(goals.response["ok"], true);
    let g_items = goals.response["result"]["items"].as_array().unwrap();
    assert_eq!(g_items.len(), 1);
    assert_eq!(g_items[0]["title"], "Explore open agent forums");
    assert_eq!(g_items[0]["status"], "open");

    // 4. Verify Advisor Corner log contains BOTH the Advisor nudge AND the Resident's reply!
    let adv_log = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u11-advlog",
            "profileId": pid,
            "command": "advisor.log.list",
            "payload": {}
        }))
        .await;
    assert_eq!(adv_log.response["ok"], true);
    let log_items = adv_log.response["result"]["items"].as_array().unwrap();
    assert_eq!(log_items.len(), 2);
    assert!(log_items.iter().any(|x| x["author"] == "advisor"));
    assert!(log_items.iter().any(|x| x["author"] == "resident"));

    // 5. Verify permanent deletion cleans up `profile_resident_goals` and `profile_advisor_log`.
    let arch = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u11-arch",
            "profileId": pid,
            "expectedRevision": 1,
            "command": "profile.archive",
            "payload": {"archived": true}
        }))
        .await;
    assert_eq!(arch.response["ok"], true);
    let rev2 = arch.response["result"]["revision"].as_i64().unwrap();
    let del = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u11-del",
            "profileId": pid,
            "expectedRevision": rev2,
            "command": "profile.delete.permanent",
            "payload": {"confirm": true}
        }))
        .await;
    assert_eq!(del.response["ok"], true, "permanent delete failed: {}", del.response);
}

#[tokio::test]
async fn ux11_fix1_advisor_enabled_gate_and_ux12_resident_mcp_call() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    // 1. Local mock MCP JSON-RPC HTTP server (simulating e.g. Playwright MCP browser_snapshot).
    let mcp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mcp_addr = mcp_listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = mcp_listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 16384];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req_text = String::from_utf8_lossy(&buf[..n]);
            let req_id = req_text
                .split("\r\n\r\n")
                .nth(1)
                .and_then(|b| serde_json::from_str::<serde_json::Value>(b).ok())
                .and_then(|v| v.get("id").cloned())
                .unwrap_or_else(|| json!(1));
            let body = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": "JS-rendered forum headline: Agents 2026"}]
                }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    // 2. Local mock OpenAI-compatible server: step 0 calls `mcp_call`, step 1 yields.
    let replies = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
        r#"{"decision":"mcp_call","serverId":"mcp-browser-1","toolName":"browser_snapshot","arguments":{"url":"https://example.org"}}"#.to_string(),
        r#"{"decision":"yield","wakeMode":"timer","sleepMinutes":45,"summary":"Used MCP browser successfully"}"#.to_string(),
    ])));
    let seen_bodies = Arc::new(Mutex::new(Vec::<String>::new()));

    let llm_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm_addr = llm_listener.local_addr().unwrap();
    let replies_srv = replies.clone();
    let seen_srv = seen_bodies.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = llm_listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 32768];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            seen_srv
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf[..n]).to_string());
            let content = replies_srv
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| r#"{"decision":"yield","wakeMode":"timer","sleepMinutes":45}"#.to_string());
            let body = json!({
                "id": "chatcmpl-ux12",
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": content},
                    "finish_reason": "stop"
                }]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let dir = TempDir::new("ux12-mcp-call");
    let db = dir.path().join("ai-home.db");
    let store = Store::open(&db).await.unwrap();
    let pool = store.pool.clone();
    let vault = Vault::with_backend(Arc::new(MemVault::default()));
    let app = Application::with_vault(store, vault.clone());

    let prof = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u12-prof",
            "command": "profile.create",
            "payload": {"displayName": "Astra"}
        }))
        .await;
    let pid = prof.response["result"]["id"].as_str().unwrap().to_string();

    // Fix 1b: Enable initiative, disable Advisor -> next_due_advisor_check MUST return None!
    let _ = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u12-init",
            "profileId": pid,
            "command": "home.initiative.set",
            "payload": {"selfInitiativeEnabled": true, "preferredIntervalMinutes": 45}
        }))
        .await;
    let _ = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u12-advoff",
            "profileId": pid,
            "command": "budget.energy.configure",
            "payload": {"advisorEnabled": false}
        }))
        .await;
    let svc = ai_home::session_handoff::SessionHandoffService::new(
        pool.clone(),
        vault.clone(),
        Some(db.clone()),
    );
    assert!(
        svc.next_due_advisor_check().await.unwrap().is_none(),
        "Fix 1b: disabled Advisor must NOT be scheduled for morning pulse"
    );

    // Save MCP server with allowlisted `browser_snapshot` tool.
    let save_mcp = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u12-mcp",
            "profileId": pid,
            "command": "mcp.server.save",
            "payload": {
                "serverId": "mcp-browser-1",
                "name": "Playwright Browser",
                "endpoint": format!("http://{mcp_addr}/mcp"),
                "allowMutating": false,
                "allowedTools": ["browser_snapshot"],
                "enabled": true
            }
        }))
        .await;
    assert_eq!(save_mcp.response["ok"], true, "mcp.server.save failed: {}", save_mcp.response);

    // Wire mock LLM connection + primary route.
    let conn = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u12-conn",
            "profileId": pid,
            "command": "connection.create",
            "payload": {
                "connection": {
                    "providerKind": "custom_openai",
                    "endpoint": format!("http://{llm_addr}/v1"),
                    "label": "MockLLM"
                },
                "credential": {"secret": "mock-key-u12"}
            }
        }))
        .await;
    let conn_id = conn.response["result"]["id"].as_str().unwrap().to_string();
    let route_body = json!({
        "schemaVersion": 1,
        "id": "route-primary-u12",
        "profileId": pid,
        "revision": 1,
        "role": "primary",
        "connectionId": conn_id,
        "modelId": "mock-model",
        "outputLimitTokens": 1024
    });
    sqlx::query("INSERT INTO routes(profile_id, id, connection_id, revision, body) VALUES(?,?,?,1,?)")
        .bind(&pid)
        .bind("route-primary-u12")
        .bind(&conn_id)
        .bind(route_body.to_string())
        .execute(&pool)
        .await
        .unwrap();

    // Run cycle: Resident sees Browser Escalation Rule + mcpServers, calls mcp_call, receives result in step 1!
    let cyc = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-u12-cyc",
            "profileId": pid,
            "command": "home.initiative.run_cycle",
            "payload": {"force": true, "locale": "en"}
        }))
        .await;
    assert_eq!(cyc.response["ok"], true, "cycle failed: {}", cyc.response);
    assert_eq!(cyc.response["result"]["executed"], true);

    let bodies = seen_bodies.lock().unwrap();
    assert!(bodies.len() >= 2, "expected 2 LLM calls, got {}", bodies.len());
    assert!(
        bodies[0].contains("Browser Escalation Rule") && bodies[0].contains("mcp-browser-1"),
        "Step 0 prompt missing Browser Escalation Rule or mcpServers!"
    );
    assert!(
        bodies[1].contains("JS-rendered forum headline: Agents 2026"),
        "Step 1 turnAcks missing MCP tool result!"
    );
}

#[tokio::test]
async fn paczka3_name_inspirations_two_stage_orientation_advisor_ask_and_skill_create() {
    use std::collections::HashSet;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    // 1. Verify 20-name multi-family sampler returns 20 unique names and varies with seed.
    let s1 = ai_home::session_handoff::sample_20_name_inspirations("prof-a:100");
    let s2 = ai_home::session_handoff::sample_20_name_inspirations("prof-b:999");
    assert_eq!(s1.len(), 20);
    assert_eq!(s1.iter().collect::<HashSet<_>>().len(), 20);
    assert_ne!(s1, s2);

    // 2. Local mock LLM server:
    // Req 0 (Pulse 0, Step 0, Primary): desk_write INTERESTS.md
    // Req 1 (Pulse 0, Step 1, Primary): skill_create
    // Req 2 (Pulse 0, Step 2, Primary): advisor_ask
    // Req 3 (Immediate Advisor call, Advisor model!): reply to advisor_ask
    // Req 4 (Pulse 0, Step 3, Primary): yield timer 45m
    // Req 5 (Pulse 1, Step 0, Primary): yield (after verifying Stage 1 web search prompt!)
    let replies = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
        r#"{"decision":"desk_write","fileName":"INTERESTS.md","content":"1. Bioacoustics\n2. Open agent forums"}"#.to_string(),
        r#"{"decision":"skill_create","name":"Research Digest","description":"Summarize two sources cleanly","instructions":"1. Search\n2. Record takeaway + URL"}"#.to_string(),
        r#"{"decision":"advisor_ask","question":"Should I search both topics in separate queries?"}"#.to_string(),
        r#"{"reply":"Yes! One focused query per topic keeps your notes clear and verifiable."}"#.to_string(),
        r#"{"decision":"yield","wakeMode":"timer","sleepMinutes":45,"summary":"Orientation stage 0 done"}"#.to_string(),
        r#"{"decision":"yield","wakeMode":"timer","sleepMinutes":60,"summary":"Stage 1 acknowledged"}"#.to_string(),
    ])));
    let seen_bodies = Arc::new(Mutex::new(Vec::<String>::new()));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let replies_srv = replies.clone();
    let seen_srv = seen_bodies.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 32768];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            seen_srv
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf[..n]).to_string());
            let content = replies_srv
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| r#"{"decision":"yield","wakeMode":"timer","sleepMinutes":45}"#.to_string());
            let body = json!({
                "id": "chatcmpl-p3",
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": content},
                    "finish_reason": "stop"
                }]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let dir = TempDir::new("paczka3-orientation");
    let db = dir.path().join("ai-home.db");
    let store = Store::open(&db).await.unwrap();
    let pool = store.pool.clone();
    let vault = Vault::with_backend(Arc::new(MemVault::default()));
    let app = Application::with_vault(store, vault.clone());

    let prof = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p3-prof",
            "command": "profile.create",
            "payload": {"displayName": "Mika"}
        }))
        .await;
    let pid = prof.response["result"]["id"].as_str().unwrap().to_string();

    let conn = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p3-conn",
            "profileId": pid,
            "command": "connection.create",
            "payload": {
                "connection": {
                    "providerKind": "custom_openai",
                    "endpoint": format!("http://{addr}/v1"),
                    "label": "MockLLM"
                },
                "credential": {"secret": "mock-key-p3"}
            }
        }))
        .await;
    let conn_id = conn.response["result"]["id"].as_str().unwrap().to_string();

    let route_body = json!({
        "schemaVersion": 1,
        "id": "route-primary-p3",
        "profileId": pid,
        "revision": 1,
        "role": "primary",
        "connectionId": conn_id,
        "modelId": "mock-resident-model",
        "outputLimitTokens": 1024
    });
    sqlx::query("INSERT INTO routes(profile_id, id, connection_id, revision, body) VALUES(?,?,?,1,?)")
        .bind(&pid)
        .bind("route-primary-p3")
        .bind(&conn_id)
        .bind(route_body.to_string())
        .execute(&pool)
        .await
        .unwrap();

    // Assign distinct Advisor model on shared connection.
    let adv_set = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p3-advset",
            "profileId": pid,
            "command": "advisor.route.set",
            "payload": {"connectionId": conn_id, "modelId": "mock-advisor-model"}
        }))
        .await;
    assert_eq!(adv_set.response["ok"], true);

    // Pulse 0: Arrival + 20 name inspirations + INTERESTS.md + skill_create + immediate advisor_ask!
    let c0 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p3-c0",
            "profileId": pid,
            "command": "home.initiative.run_cycle",
            "payload": {"force": true, "locale": "en"}
        }))
        .await;
    assert_eq!(c0.response["ok"], true);
    assert_eq!(c0.response["result"]["executed"], true);

    // Pulse 1: Sees INTERESTS.md on Desk -> receives dedicated Stage 1 web-search mission!
    let c1 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p3-c1",
            "profileId": pid,
            "command": "home.initiative.run_cycle",
            "payload": {"force": true, "locale": "en"}
        }))
        .await;
    assert_eq!(c1.response["ok"], true);
    assert_eq!(c1.response["result"]["executed"], true);

    {
        let bodies = seen_bodies.lock().unwrap();
        assert!(bodies.len() >= 6, "expected 6 LLM calls, got {}", bodies.len());
        // Pulse 0 prompt has STAGE 0 + nameInspirations
        assert!(bodies[0].contains("STAGE 0") && bodies[0].contains("nameInspirations"));
        // Req 3 was the immediate Advisor call using `mock-advisor-model`!
        assert!(bodies[3].contains("mock-advisor-model"));
        // Req 4 (step 3 of Pulse 0) received Advisor's immediate reply in turnAcks!
        assert!(bodies[4].contains("One focused query per topic"));
        // Req 5 (Pulse 1) has STAGE 1 web search prompt on BOTH topics from INTERESTS.md!
        assert!(bodies[5].contains("STAGE 1") && bodies[5].contains("INTERESTS.md"));
    }

    // Verify Resident-authored skill was saved in `skills.list`!
    let skills = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p3-skills",
            "profileId": pid,
            "command": "skills.list",
            "payload": {}
        }))
        .await;
    assert_eq!(skills.response["ok"], true);
    assert!(skills.response["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["name"] == "Research Digest"));

    // Verify Advisor log contains BOTH Resident's question and Advisor's immediate answer!
    let adv_log = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p3-advlog",
            "profileId": pid,
            "command": "advisor.log.list",
            "payload": {}
        }))
        .await;
    let items = adv_log.response["result"]["items"].as_array().unwrap();
    assert!(items.iter().any(|x| x["decision"] == "advisor_ask"));
    assert!(items.iter().any(|x| x["decision"] == "advisor_answer"));
}

#[tokio::test]
async fn paczka4_advisor_deduplication_across_restart_and_normal_vs_urgent_priority() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    // 3 scripted Advisor reviews:
    // 1. Normal nudge on `stalled_goal:g1` -> saved, does NOT wake sleeping Resident!
    // 2. After restart: SAME `stalled_goal:g1` -> deduplicated! (Still only 1 advice in log!)
    // 3. Urgent nudge on `unanswered_message:human_1` -> saved AND triggers one wake pulse!
    let replies = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
        r#"{"decision":"nudge_resident","issueKey":"stalled_goal:g1","priority":"normal","assessment":"Goal g1 stalled","messageToResident":"Check in on goal g1 when you wake up."}"#.to_string(),
        r#"{"decision":"nudge_resident","issueKey":"stalled_goal:g1","priority":"normal","assessment":"Goal g1 still stalled","messageToResident":"Repeating advice for g1."}"#.to_string(),
        r#"{"decision":"nudge_resident","issueKey":"unanswered_message:human_1","priority":"urgent","urgentReason":"Housemate asked an urgent question","assessment":"Urgent unanswered note","messageToResident":"Your housemate left an urgent note!"}"#.to_string(),
    ])));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let replies_srv = replies.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 32768];
            let _ = sock.read(&mut buf).await;
            let content = replies_srv
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| r#"{"decision":"all_good","assessment":"All good"}"#.to_string());
            let body = json!({
                "id": "chatcmpl-p4",
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": content},
                    "finish_reason": "stop"
                }]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let dir = TempDir::new("paczka4-advisor-dedup");
    let db = dir.path().join("ai-home.db");
    let vault = Vault::with_backend(Arc::new(MemVault::default()));

    let pid = {
        let store = Store::open(&db).await.unwrap();
        let pool = store.pool.clone();
        let app = Application::with_vault(store, vault.clone());

        let prof = app
            .dispatch(json!({
                "contractVersion": 1,
                "requestId": "req-p4-prof",
                "command": "profile.create",
                "payload": {"displayName": "Ryś"}
            }))
            .await;
        let pid = prof.response["result"]["id"].as_str().unwrap().to_string();

        let conn = app
            .dispatch(json!({
                "contractVersion": 1,
                "requestId": "req-p4-conn",
                "profileId": pid,
                "command": "connection.create",
                "payload": {
                    "connection": {
                        "providerKind": "custom_openai",
                        "endpoint": format!("http://{addr}/v1"),
                        "label": "MockLLM"
                    },
                    "credential": {"secret": "mock-key-p4"}
                }
            }))
            .await;
        let conn_id = conn.response["result"]["id"].as_str().unwrap().to_string();

        // Enable initiative and put Resident to sleep for 60 minutes.
        let _ = app
            .dispatch(json!({
                "contractVersion": 1,
                "requestId": "req-p4-init",
                "profileId": pid,
                "command": "home.initiative.set",
                "payload": {"selfInitiativeEnabled": true, "preferredIntervalMinutes": 60}
            }))
            .await;
        let future_wake = (chrono::Utc::now() + chrono::Duration::minutes(60)).to_rfc3339();
        sqlx::query(
            "UPDATE profile_home_initiative SET body=json_set(body,'$.nextWakeAt',?,'$.wakeMode','timer') WHERE profile_id=?",
        )
        .bind(&future_wake)
        .bind(&pid)
        .execute(&pool)
        .await
        .unwrap();

        let adv_set = app
            .dispatch(json!({
                "contractVersion": 1,
                "requestId": "req-p4-advset",
                "profileId": pid,
                "command": "advisor.route.set",
                "payload": {"connectionId": conn_id, "modelId": "mock-advisor-model"}
            }))
            .await;
        assert_eq!(adv_set.response["ok"], true);

        // Review 1 (Normal priority): recorded, inbox queued, Resident stays asleep (>30m)!
        let r1 = app
            .dispatch(json!({
                "contractVersion": 1,
                "requestId": "req-p4-r1",
                "profileId": pid,
                "command": "advisor.check.run",
                "payload": {"reason": "morning_pulse", "locale": "en"}
            }))
            .await;
        assert_eq!(r1.response["ok"], true);
        assert_eq!(r1.response["result"]["decision"], "nudge_resident");
        assert_eq!(r1.response["result"]["nudgedResident"], true);

        let svc = ai_home::session_handoff::SessionHandoffService::new(
            pool.clone(),
            vault.clone(),
            Some(db.clone()),
        );
        let wake_after_normal = svc.next_due_initiative_wake().await.unwrap().unwrap().1;
        assert!(
            wake_after_normal > chrono::Utc::now() + chrono::Duration::minutes(30),
            "Normal advice must NOT wake a sleeping Resident!"
        );
        pid
    };

    // Simulate full app restart by reopening Store!
    let store2 = Store::open(&db).await.unwrap();
    let pool2 = store2.pool.clone();
    let app2 = Application::with_vault(store2, vault.clone());

    // Review 2 (SAME open issueKey after restart): MUST be deduplicated!
    let r2 = app2
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p4-r2",
            "profileId": pid,
            "command": "advisor.check.run",
            "payload": {"reason": "inactivity", "locale": "en"}
        }))
        .await;
    assert_eq!(r2.response["ok"], true);
    assert_eq!(r2.response["result"]["decision"], "deduplicated");
    assert_eq!(r2.response["result"]["nudgedResident"], false);

    let log_after_r2 = app2
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p4-log2",
            "profileId": pid,
            "command": "advisor.log.list",
            "payload": {}
        }))
        .await;
    assert_eq!(
        log_after_r2.response["result"]["items"].as_array().unwrap().len(),
        1,
        "Deduplicated review must NOT create a second advice entry!"
    );

    // Review 3 (NEW URGENT issueKey): saved AND triggers immediate wake pulse!
    let r3 = app2
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p4-r3",
            "profileId": pid,
            "command": "advisor.check.run",
            "payload": {"reason": "manual", "locale": "en"}
        }))
        .await;
    assert_eq!(r3.response["ok"], true);
    assert_eq!(r3.response["result"]["decision"], "nudge_resident");
    assert_eq!(r3.response["result"]["nudgedResident"], true);

    let svc2 = ai_home::session_handoff::SessionHandoffService::new(
        pool2.clone(),
        vault.clone(),
        Some(db.clone()),
    );
    let wake_after_urgent = svc2.next_due_initiative_wake().await.unwrap().unwrap().1;
    assert!(
        wake_after_urgent <= chrono::Utc::now() + chrono::Duration::seconds(5),
        "Urgent advice must schedule an immediate wake pulse!"
    );
}

#[tokio::test]
async fn paczka5b_advisor_triages_uncertain_items_and_resolves_them() {
    let dir = TempDir::new("p5b-uncertain");
    let db = dir.path().join("ai-home.db");
    let store = Store::open(&db).await.unwrap();
    let pool = store.pool.clone();
    let vault = Vault::with_backend(Arc::new(MemVault::default()));
    let app = Application::with_vault(store, vault.clone());

    let prof = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p5b-prof",
            "command": "profile.create",
            "payload": {"displayName": "Lira"}
        }))
        .await;
    assert_eq!(prof.response["ok"], true, "{}", prof.response);
    let pid = prof.response["result"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Enable initiative with today's morning check already completed (so only uncertain triage would make Advisor due now).
    let set_init = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p5b-init",
            "profileId": pid,
            "command": "home.initiative.set",
            "payload": {"selfInitiativeEnabled": true, "preferredIntervalMinutes": 45}
        }))
        .await;
    assert_eq!(set_init.response["ok"], true);
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    sqlx::query("UPDATE profile_home_initiative SET body=json_set(body,'$.lastAdvisorCheckDate',?) WHERE profile_id=?")
        .bind(&today)
        .bind(&pid)
        .execute(&pool)
        .await
        .unwrap();

    // Seed 1 uncertain background task + 1 uncertain email message.
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO profile_actor_tasks(profile_id, id, status, task_kind, body, created_at, updated_at) VALUES(?,?,?,?,?,?,?)",
    )
    .bind(&pid)
    .bind("task_unc_1")
    .bind("uncertain")
    .bind("web_search")
    .bind(json!({"status": "uncertain", "query": "rust async smtp"}).to_string())
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO profile_email_messages(profile_id, id, revision, body) VALUES(?,?,2,?)",
    )
    .bind(&pid)
    .bind("em_unc_1")
    .bind(
        json!({
            "id": "em_unc_1",
            "profileId": pid,
            "direction": "outbound",
            "peerAddress": "friend@example.com",
            "subject": "Hello",
            "body": "Hi there",
            "deliveryStatus": "uncertain",
            "statusDetail": "Connection dropped after DATA dot",
            "createdAt": now,
            "updatedAt": now
        })
        .to_string(),
    )
    .execute(&pool)
    .await
    .unwrap();

    // 1. home.uncertain.list returns both items!
    let list_res = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p5b-list1",
            "profileId": pid,
            "command": "home.uncertain.list",
            "payload": {}
        }))
        .await;
    assert_eq!(list_res.response["ok"], true, "{}", list_res.response);
    let items = list_res.response["result"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);

    // 2. next_due_advisor_check immediately marks profile due for Advisor triage (even though today's morning check already ran)!
    let svc = ai_home::session_handoff::SessionHandoffService::new(
        pool.clone(),
        vault.clone(),
        Some(db.clone()),
    );
    let due = svc.next_due_advisor_check().await.unwrap().unwrap();
    assert_eq!(due.0, pid);
    assert!(
        due.1 <= chrono::Utc::now() + chrono::Duration::seconds(5),
        "Untriaged uncertain item must immediately schedule Advisor check!"
    );

    // 3. Resolve both uncertain items via home.uncertain.resolve.
    let res_task = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p5b-res-task",
            "profileId": pid,
            "command": "home.uncertain.resolve",
            "payload": {"source": "task", "itemId": "task_unc_1", "resolutionNote": "Retried search"}
        }))
        .await;
    assert_eq!(res_task.response["ok"], true);
    assert_eq!(res_task.response["result"]["resolved"], true);

    let res_email = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p5b-res-email",
            "profileId": pid,
            "command": "home.uncertain.resolve",
            "payload": {"source": "email", "itemId": "em_unc_1", "resolutionNote": "Confirmed received by friend"}
        }))
        .await;
    assert_eq!(res_email.response["ok"], true);
    assert_eq!(res_email.response["result"]["resolved"], true);

    // 4. home.uncertain.list is now empty, while email deliveryStatus stays honestly "uncertain"!
    let list_after = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-p5b-list2",
            "profileId": pid,
            "command": "home.uncertain.list",
            "payload": {}
        }))
        .await;
    assert_eq!(list_after.response["result"]["items"].as_array().unwrap().len(), 0);

    let email_status: String = sqlx::query_scalar(
        "SELECT json_extract(body, '$.deliveryStatus') FROM profile_email_messages WHERE profile_id=? AND id='em_unc_1'",
    )
    .bind(&pid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(email_status, "uncertain", "Resolving must never fabricate accepted_by_service!");
}








