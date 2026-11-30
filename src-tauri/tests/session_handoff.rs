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

    // 3. Trigger first autonomous cycle -> Resident writes WELCOME-HOME.md and greets on Home Board.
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
    assert_eq!(run1.response["result"]["executed"], true);
    assert_eq!(run1.response["result"]["mode"], "orientation");
    assert_eq!(run1.response["result"]["decision"], "board_post");
    assert_eq!(run1.response["result"]["cyclesCompleted"], 1);
    assert!(run1.response["result"]["nextWakeAt"].is_string());

    // Idempotent replay returns exact same result without duplicating cycle.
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

    // Verify WELCOME-HOME.md is on Desk and greeting note is on Home Board.
    let desk = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-wk-desk",
            "profileId": pid,
            "command": "home.desk.list",
            "payload": {}
        }))
        .await;
    assert!(desk.response["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["fileName"] == "WELCOME-HOME.md"));

    let board = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-wk-board",
            "profileId": pid,
            "command": "home.board.list",
            "payload": {}
        }))
        .await;
    assert!(board.response["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["author"] == "resident" && n["body"].as_str().unwrap_or("").contains("Aurelia")));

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
async fn actor_mailbox_instant_ack_human_board_reactive_event_and_delivery() {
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

    // 3. Running an actor cycle delivers the unread events (marking unreadCount -> 0).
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
    assert_eq!(run.response["result"]["executed"], true);

    let inbox2 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-act-inb2",
            "profileId": pid,
            "command": "actor.inbox.list",
            "payload": {"status": "unread"}
        }))
        .await;
    assert_eq!(inbox2.response["result"]["unreadCount"], 0);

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


