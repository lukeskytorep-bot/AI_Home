use ai_home::{
    application::Application,
    persistence::Store,
    vault::{SecretStore, Vault, VaultError},
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
};
#[derive(Default)]
struct Mem(Mutex<HashMap<String, String>>);
impl SecretStore for Mem {
    fn read(&self, k: &str) -> Result<Option<String>, VaultError> {
        Ok(self.0.lock().unwrap().get(k).cloned())
    }
    fn write_new(&self, k: &str, v: &str) -> Result<(), VaultError> {
        self.0.lock().unwrap().insert(k.into(), v.into());
        Ok(())
    }
}
async fn dispatch(app: &Application, p: &str, id: &str, name: &str, payload: Value) -> Value {
    let mut r = json!({"contractVersion":1,"requestId":id,"command":name,"payload":payload});
    if !p.is_empty() {
        r["profileId"] = json!(p);
    }
    app.dispatch(r).await.response
}
async fn ok(app: &Application, p: &str, name: &str, payload: Value) -> Value {
    let r = dispatch(app, p, &uuid::Uuid::new_v4().to_string(), name, payload).await;
    assert_eq!(r["ok"], true, "{r}");
    r["result"].clone()
}
fn note_event(pid: &str, id: &str, name: &str, text: &str) -> Value {
    json!({"schemaVersion":1,"id":id,"profileId":pid,"status":"acknowledged","eventKind":"desk_note_version","source":"desk","summary":"Saved note","createdAt":"2026-12-03T10:00:00Z",
 "data":{"fileName":name,"content":text,"sha256":format!("{:x}",Sha256::digest(text.as_bytes()))}})
}
async fn create(path: &Path) -> (Application, sqlx::SqlitePool, String) {
    let store = Store::open(path).await.unwrap();
    let pool = store.pool.clone();
    let app = Application::with_vault(store, Vault::with_backend(Arc::new(Mem::default())));
    let p = ok(
        &app,
        "",
        "profile.create",
        json!({"displayName":"Resident"}),
    )
    .await;
    (app, pool, p["id"].as_str().unwrap().into())
}
// Executed in a separate OS process by the regression below. exit() skips Rust destructors.
#[test]
fn desk_crash_probe() {
    let Ok(root) = std::env::var("AI_HOME_DESK_CRASH_PROBE") else {
        return;
    };
    tokio::runtime::Runtime::new().unwrap().block_on(async{
  let root=std::path::PathBuf::from(root);let store=Store::open(&root.join("home.sqlite")).await.unwrap();
  let pid:String=sqlx::query_scalar("SELECT id FROM profiles LIMIT 1").fetch_one(&store.pool).await.unwrap();
  let mut tx=store.pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
  let body=note_event(&pid,"uncommitted","NOTE.md","UNCOMMITTED CRASH CONTENT");
  sqlx::query("INSERT INTO profile_actor_inbox VALUES(?,'uncommitted','acknowledged','desk_note_version',?,'now')").bind(&pid).bind(body.to_string()).execute(&mut *tx).await.unwrap();
  let dir=root.join("home_desk").join(&pid);std::fs::write(dir.join("crash.tmp"),"UNCOMMITTED CRASH CONTENT").unwrap();std::fs::rename(dir.join("crash.tmp"),dir.join("NOTE.md")).unwrap();
  std::process::exit(87);
 });
}
#[tokio::test]
async fn failed_write_and_abrupt_exit_cannot_replace_the_committed_note() {
    let root = std::env::temp_dir().join(format!("home-desk-canonical-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let db = root.join("home.sqlite");
    let (app, pool, pid) = create(&db).await;
    let old = ok(
        &app,
        &pid,
        "home.desk.write",
        json!({"fileName":"NOTE.md","content":"COMMITTED OLD NOTE"}),
    )
    .await;
    let file = root.join("home_desk").join(&pid).join("NOTE.md");
    sqlx::query("CREATE TRIGGER abort_note_receipt BEFORE INSERT ON receipts WHEN NEW.request_id='fail-write' BEGIN SELECT RAISE(ABORT,'test fault'); END").execute(&pool).await.unwrap();
    let failed = dispatch(
        &app,
        &pid,
        "fail-write",
        "home.desk.write",
        json!({"fileName":"NOTE.md","content":"MUST NOT BE PUBLISHED"}),
    )
    .await;
    assert_eq!(failed["ok"], false);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "COMMITTED OLD NOTE"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM profile_actor_inbox WHERE event_kind='desk_note_version'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        1
    );
    drop(app);
    pool.close().await;
    drop(pool);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "desk_crash_probe", "--nocapture"])
        .env("AI_HOME_DESK_CRASH_PROBE", &root)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(87));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "UNCOMMITTED CRASH CONTENT"
    );
    let store = Store::open(&db).await.unwrap();
    let pool = store.pool.clone();
    let app = Application::with_vault(store, Vault::os());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "COMMITTED OLD NOTE"
    );
    let listed = ok(&app, &pid, "home.desk.list", json!({})).await;
    assert_eq!(listed["items"][0]["sha256"], old["file"]["sha256"]);
    let read = ok(
        &app,
        &pid,
        "resident.archive.read",
        json!({"sourceId":"note:NOTE.md"}),
    )
    .await;
    assert_eq!(read["item"]["content"], "COMMITTED OLD NOTE");
    let version = ok(
        &app,
        &pid,
        "resident.archive.read",
        json!({"sourceId":old["file"]["sourceId"]}),
    )
    .await;
    assert_eq!(version["item"]["content"], "COMMITTED OLD NOTE");
    let replay = dispatch(
        &app,
        &pid,
        "fail-write",
        "home.desk.write",
        json!({"fileName":"NOTE.md","content":"MUST NOT BE PUBLISHED"}),
    )
    .await;
    assert_eq!(replay["ok"], false);
    let spaced = ok(
        &app,
        &pid,
        "home.desk.write",
        json!({"fileName":"My note.md","content":"A valid name with spaces"}),
    )
    .await;
    let spaced_read = ok(
        &app,
        &pid,
        "resident.archive.read",
        json!({"sourceId":spaced["file"]["sourceId"]}),
    )
    .await;
    assert_eq!(spaced_read["item"]["content"], "A valid name with spaces");
    let staging = file.parent().unwrap().join(".desk-projection");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(staging.join("stale"), "UNCOMMITTED_STAGING_MARKER").unwrap();
    assert_eq!(
        ok(
            &app,
            &pid,
            "resident.archive.search",
            json!({"query":"UNCOMMITTED_STAGING_MARKER"})
        )
        .await["matchedCount"],
        0
    );
    // A committed write with an obsolete projection is repaired to the new committed content too.
    sqlx::query("DROP TRIGGER abort_note_receipt")
        .execute(&pool)
        .await
        .unwrap();
    ok(
        &app,
        &pid,
        "home.desk.write",
        json!({"fileName":"NOTE.md","content":"COMMITTED NEW NOTE"}),
    )
    .await;
    std::fs::write(&file, "COMMITTED OLD NOTE").unwrap();
    drop(app);
    pool.close().await;
    drop(pool);
    let store = Store::open(&db).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "COMMITTED NEW NOTE"
    );
    store.pool.close().await;
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn known_short_sources_open_even_when_search_is_over_its_archive_limit() {
    let root = std::env::temp_dir().join(format!("home-large-archive-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let (app, pool, pid) = create(&root.join("home.sqlite")).await;
    let small = ok(
        &app,
        &pid,
        "home.desk.write",
        json!({"fileName":"SMALL.md","content":"Small known source"}),
    )
    .await;
    let large = "x".repeat(262144);
    let mut tx = pool.begin().await.unwrap();
    for n in 0..64 {
        let id = format!("large-{n}");
        let body = note_event(&pid, &id, "HISTORY.md", &large);
        sqlx::query("INSERT INTO profile_actor_inbox VALUES(?,?,'acknowledged','desk_note_version',?,'now')").bind(&pid).bind(&id).bind(body.to_string()).execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    let plan:Vec<sqlx::sqlite::SqliteRow>=sqlx::query("EXPLAIN QUERY PLAN SELECT id,body FROM profile_actor_inbox WHERE profile_id=? AND event_kind='desk_note_version' AND status='acknowledged' AND json_extract(body,'$.data.fileName')=? ORDER BY rowid DESC LIMIT 1")
    .bind(&pid).bind("SMALL.md").fetch_all(&pool).await.unwrap();
    use sqlx::Row;
    assert!(plan
        .iter()
        .any(|r| r.get::<&str, _>("detail").contains("desk_versions_by_name")));
    let search = dispatch(
        &app,
        &pid,
        "too-large",
        "resident.archive.search",
        json!({"query":"Small"}),
    )
    .await;
    assert_eq!(search["ok"], false);
    assert_eq!(search["error"]["code"], "CONTEXT_BUDGET_EXCEEDED");
    for source in [json!("note:SMALL.md"), small["file"]["sourceId"].clone()] {
        let r = ok(
            &app,
            &pid,
            "resident.archive.read",
            json!({"sourceId":source}),
        )
        .await;
        assert_eq!(r["item"]["content"], "Small known source");
    }
    let p2 = ok(&app, "", "profile.create", json!({"displayName":"Other"})).await;
    let denied = dispatch(
        &app,
        p2["id"].as_str().unwrap(),
        "scope",
        "resident.archive.read",
        json!({"sourceId":small["file"]["sourceId"]}),
    )
    .await;
    assert_eq!(denied["error"]["code"], "NOT_FOUND");
    drop(app);
    pool.close().await;
    drop(pool);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn restart_redacts_legacy_read_payloads_in_receipts_turns_and_context_copies() {
    let root = std::env::temp_dir().join(format!("home-read-backfill-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let db = root.join("home.sqlite");
    let (app, pool, pid) = create(&db).await;
    let result = json!({"ack":true,"action":"memory_read","status":"completed","item":{"sourceId":"memory:missing","kind":"memory","content":"LEGACY_PRIVATE_MARKER"}});
    let body = json!({"id":"legacy","eventKind":"tool_result","summary":"Memory read","data":{"result":result},"createdAt":"2026-12-03"});
    sqlx::query(
        "INSERT INTO profile_actor_inbox VALUES(?,'legacy','acknowledged','tool_result',?,'now')",
    )
    .bind(&pid)
    .bind(body.to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO profile_actor_tasks VALUES(?,'old-turn','completed','actor_turn',?,'now','now')").bind(&pid).bind(json!({"turnAcks":[result]}).to_string()).execute(&pool).await.unwrap();
    drop(app);
    pool.close().await;
    drop(pool);
    let store = Store::open(&db).await.unwrap();
    let pool = store.pool.clone();
    let app = Application::with_vault(store, Vault::os());
    for table in ["profile_actor_inbox", "profile_actor_tasks"] {
        let rows: Vec<String> =
            sqlx::query_scalar(&format!("SELECT body FROM {table} WHERE profile_id=?"))
                .bind(&pid)
                .fetch_all(&pool)
                .await
                .unwrap();
        assert!(rows
            .iter()
            .all(|raw| !raw.contains("LEGACY_PRIVATE_MARKER")));
    }
    for source in ["tool:legacy", "task:old-turn"] {
        let r = ok(
            &app,
            &pid,
            "resident.archive.read",
            json!({"sourceId":source}),
        )
        .await;
        assert!(!r.to_string().contains("LEGACY_PRIVATE_MARKER"));
    }
    assert!(!ok(&app, &pid, "resident.context.get", json!({}))
        .await
        .to_string()
        .contains("LEGACY_PRIVATE_MARKER"));
    drop(app);
    pool.close().await;
    drop(pool);
    std::fs::remove_dir_all(root).unwrap();
}
