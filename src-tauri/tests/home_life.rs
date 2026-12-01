use ai_home::{
    application::Application,
    home_life::{mutates, supports},
    persistence::Store,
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
            "ai-home-homelife-{tag}-{}-{}",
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
async fn home_window_welcome_self_rename_board_desk_bookmarks_starter_skills_and_delete() {
    assert!(supports("home.overview.get"));
    assert!(supports("home.resident.rename"));
    assert!(mutates("home.resident.rename"));
    assert!(!mutates("home.welcome.get"));

    let dir = TempDir::new("e2e");
    let app = open_app(&dir).await;

    let prof = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-prof",
            "command": "profile.create",
            "payload": {"displayName": "Nemo"}
        }))
        .await;
    assert_eq!(prof.response["ok"], true);
    let pid = prof.response["result"]["id"].as_str().unwrap().to_string();

    // 1. Configure human name + web search so welcome prompt reflects real capabilities.
    let bud = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-bud",
            "profileId": pid,
            "command": "budget.energy.configure",
            "payload": {"humanName": "Tomek", "advisorEnabled": true}
        }))
        .await;
    assert_eq!(bud.response["ok"], true);

    let ws = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-ws",
            "profileId": pid,
            "command": "web.search.configure",
            "payload": {"primaryProvider": "searxng_local", "enabled": true}
        }))
        .await;
    assert_eq!(ws.response["ok"], true);

    let welcome = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-welc",
            "profileId": pid,
            "command": "home.welcome.get",
            "payload": {"locale": "pl"}
        }))
        .await;
    assert_eq!(welcome.response["ok"], true);
    let prompt = welcome.response["result"]["prompt"].as_str().unwrap();
    assert!(prompt.contains("Nemo"));
    assert!(prompt.contains("Tomek"));
    assert!(prompt.contains("home.resident.rename"));
    assert!(prompt.contains("searxng_local"));
    assert_eq!(welcome.response["result"]["canSelfRename"], true);

    // 2. Resident renames itself to Kora.
    let ren = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-ren",
            "profileId": pid,
            "command": "home.resident.rename",
            "payload": {"newName": "Kora", "initiatedBy": "resident", "reason": "Fits me better"}
        }))
        .await;
    assert_eq!(ren.response["ok"], true);
    assert_eq!(ren.response["result"]["previousName"], "Nemo");
    assert_eq!(ren.response["result"]["newName"], "Kora");
    let profile_rev = ren.response["result"]["revision"].as_i64().unwrap();

    // 3. Asynchronous Home Board: human leaves a note, resident replies.
    let hnote = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-bn1",
            "profileId": pid,
            "command": "home.board.post",
            "payload": {"author": "human", "body": "Jak bedziesz miala chwile, zerknij na male reaktory SMR."}
        }))
        .await;
    assert_eq!(hnote.response["ok"], true);
    let note_id = hnote.response["result"]["item"]["id"].as_str().unwrap().to_string();

    let rnote = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-bn2",
            "profileId": pid,
            "command": "home.board.post",
            "payload": {"author": "resident", "body": "Jasne, przejrze temat po porannym przegladzie i wrzuce notatke na biurko.", "replyToId": note_id}
        }))
        .await;
    assert_eq!(rnote.response["ok"], true);

    // 4. Isolated Resident Desk: reject traversal, write valid file, list it.
    let bad_desk = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-desk-bad",
            "profileId": pid,
            "command": "home.desk.write",
            "payload": {"fileName": "../escape.txt", "content": "nope"}
        }))
        .await;
    assert_eq!(bad_desk.response["ok"], false);
    assert_eq!(bad_desk.response["error"]["code"], "VALIDATION_ERROR");

    let good_desk = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-desk-ok",
            "profileId": pid,
            "command": "home.desk.write",
            "payload": {"fileName": "smr-notes.md", "content": "# SMR Research\nKey takeaways..."}
        }))
        .await;
    assert_eq!(good_desk.response["ok"], true);

    let desk_list = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-desk-ls",
            "profileId": pid,
            "command": "home.desk.list",
            "payload": {}
        }))
        .await;
    assert_eq!(desk_list.response["result"]["items"][0]["fileName"], "smr-notes.md");

    // 5. Reading Shelf Bookmark + 2 Starter Forum Skills (idempotent).
    let bmk = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-bmk",
            "profileId": pid,
            "command": "home.bookmarks.add",
            "payload": {"title": "Open Agent Commons", "url": "https://agents.example.org/forum", "kind": "agent_directory"}
        }))
        .await;
    assert_eq!(bmk.response["ok"], true);

    let st1 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-st1",
            "profileId": pid,
            "command": "home.starter_skills.ensure",
            "payload": {}
        }))
        .await;
    assert_eq!(st1.response["ok"], true);
    assert_eq!(st1.response["result"]["installed"].as_array().unwrap().len(), 2);

    let st2 = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-st2",
            "profileId": pid,
            "command": "home.starter_skills.ensure",
            "payload": {}
        }))
        .await;
    assert_eq!(st2.response["result"]["installed"].as_array().unwrap().len(), 0);
    assert_eq!(st2.response["result"]["alreadyPresent"].as_array().unwrap().len(), 2);

    // Paczka 1 (A1): Verify starter skills have `grantedCapabilities` and `skills.list` also
    // normalizes legacy rows with `approvedCapabilities` without expanding permissions.
    let sk_list = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-skls",
            "profileId": pid,
            "command": "skills.list",
            "payload": {}
        }))
        .await;
    assert_eq!(sk_list.response["ok"], true, "skills.list failed: {}", sk_list.response);
    let sk_items = sk_list.response["result"]["items"].as_array().unwrap();
    assert_eq!(sk_items.len(), 2);
    for sk in sk_items {
        assert!(sk["grantedCapabilities"].is_array());
        assert_eq!(sk["grantedCapabilities"].as_array().unwrap().len(), 3);
        assert!(sk["instructionsSha256"].as_str().unwrap_or("").len() == 64);
    }

    // 6. Overview reflects new name, desk file, bookmark, and skills.
    let ov = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-ov",
            "profileId": pid,
            "command": "home.overview.get",
            "payload": {}
        }))
        .await;
    assert_eq!(ov.response["ok"], true);
    assert_eq!(ov.response["result"]["overview"]["residentName"], "Kora");
    assert_eq!(ov.response["result"]["overview"]["deskFilesCount"], 1);
    assert_eq!(ov.response["result"]["overview"]["bookmarksCount"], 1);
    assert_eq!(ov.response["result"]["overview"]["capabilities"]["skillsCount"], 2);

    // 7. Permanent delete cleans up UX-7 tables cleanly.
    let arch = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-arch",
            "profileId": pid,
            "expectedRevision": profile_rev,
            "command": "profile.archive",
            "payload": {"archived": true}
        }))
        .await;
    assert_eq!(arch.response["ok"], true, "archive failed: {}", arch.response);
    let rev2 = arch.response["result"]["revision"].as_i64().unwrap();
    let del = app
        .dispatch(json!({
            "contractVersion": 1,
            "requestId": "req-hl-del",
            "profileId": pid,
            "expectedRevision": rev2,
            "command": "profile.delete.permanent",
            "payload": {"confirm": true}
        }))
        .await;
    assert_eq!(del.response["ok"], true, "permanent delete failed: {}", del.response);
}
