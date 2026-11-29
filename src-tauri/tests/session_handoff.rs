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
}
