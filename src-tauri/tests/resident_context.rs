use ai_home::{
    application::Application,
    persistence::Store,
    providers::{
        transport::{BoundCredential, CallBudget, Cancellation},
        ProviderChatRequest, ProviderKind, ProviderMessage, ScopeStamp,
    },
    resident_context,
    vault::{SecretStore, Vault, VaultError},
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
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
async fn command(app: &Application, p: &str, name: &str, payload: Value) -> Value {
    let mut r = json!({"contractVersion":1,"requestId":uuid::Uuid::new_v4().to_string(),"command":name,"payload":payload});
    if !p.is_empty() {
        r["profileId"] = json!(p);
    }
    let r = app.dispatch(r).await.response;
    assert_eq!(r["ok"], true, "{r}");
    r["result"].clone()
}
#[tokio::test]
async fn journal_and_notes_are_searchable_after_restart_without_cross_profile_or_false_action_receipts(
) {
    let root = std::env::temp_dir().join(format!("home-context-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let db = root.join("home.sqlite");
    let store = Store::open(&db).await.unwrap();
    let pool = store.pool.clone();
    let app = Application::with_vault(store, Vault::with_backend(Arc::new(Mem::default())));
    let p = command(&app, "", "profile.create", json!({"displayName":"Orion"})).await;
    let p = p["id"].as_str().unwrap();
    let other = command(&app, "", "profile.create", json!({"displayName":"Other"})).await;
    let other = other["id"].as_str().unwrap();
    command(&app,p,"home.board.post",json!({"author":"human","body":"Yesterday alpine research remains open, no email has been sent"})).await;
    let date = (chrono::Utc::now() - chrono::Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    sqlx::query(
        "UPDATE profile_home_board SET body=json_set(body,'$.createdAt',?) WHERE profile_id=?",
    )
    .bind(format!("{date}T12:00:00Z"))
    .bind(p)
    .execute(&pool)
    .await
    .unwrap();
    command(
        &app,
        p,
        "home.desk.write",
        json!({"fileName":"INTERESTS.md","content":"Alpine research: glaciers and geology"}),
    )
    .await;
    command(
        &app,
        other,
        "home.desk.write",
        json!({"fileName":"SECRET.md","content":"Other private alpine marker"}),
    )
    .await;
    let before = command(
        &app,
        p,
        "resident.archive.search",
        json!({"query":"alpine","kind":"note"}),
    )
    .await;
    assert_eq!(before["matchedCount"], 1);
    assert_eq!(before["results"][0]["sourceId"], "note:INTERESTS.md");
    drop(app);
    pool.close().await;
    drop(pool);
    let store = Store::open(&db).await.unwrap();
    let pool = store.pool.clone();
    let app = Application::with_vault(store, Vault::os());
    let found = command(
        &app,
        p,
        "resident.archive.search",
        json!({"query":"alpine","date":date}),
    )
    .await;
    assert_eq!(found["matchedCount"], 1);
    assert_eq!(found["results"][0]["status"], "statement");
    let note = command(
        &app,
        p,
        "resident.archive.read",
        json!({"sourceId":"note:INTERESTS.md"}),
    )
    .await;
    assert_eq!(
        note["item"]["content"],
        "Alpine research: glaciers and geology"
    );
    command(
        &app,
        p,
        "home.desk.write",
        json!({"fileName":"INTERESTS.md","content":"A new topic replaces the current file"}),
    )
    .await;
    let older = command(
        &app,
        p,
        "resident.archive.search",
        json!({"query":"glaciers","kind":"note"}),
    )
    .await;
    assert_eq!(older["matchedCount"], 1);
    let old_id = older["results"][0]["sourceId"].as_str().unwrap();
    assert!(old_id.starts_with("note-version:"));
    let old = command(&app, p, "resident.archive.read", json!({"sourceId":old_id})).await;
    assert_eq!(
        old["item"]["content"],
        "Alpine research: glaciers and geology"
    );
    let none = command(
        &app,
        p,
        "resident.archive.search",
        json!({"query":"nonexistent_uniquely_12345"}),
    )
    .await;
    assert_eq!(none["ack"], true);
    assert_eq!(none["matchedCount"], 0);
    let denied=resident_context::execute_read(&pool,p,&json!({"decision":"memory_search","query":"alpine","caseId":resident_context::case_id(other)})).await;
    assert_eq!(denied["error"], "POLICY_DENIED");
    let missing = resident_context::execute_read(
        &pool,
        p,
        &json!({"decision":"memory_read","sourceId":"note:SECRET.md"}),
    )
    .await;
    assert_eq!(missing["error"], "NOT_FOUND");
    let ctx = command(&app, p, "resident.context.get", json!({})).await;
    assert_eq!(ctx["identity"]["name"], "Orion");
    assert_eq!(ctx["activeMemory"]["state"], "not_consolidated");
    assert!(ctx.to_string().contains("Yesterday alpine"));
    assert!(!ctx.to_string().contains("Other private"));
    // Storage failure is distinguishable from a successful zero-hit search.
    sqlx::query("UPDATE profile_home_board SET body='invalid' WHERE profile_id=?")
        .bind(p)
        .execute(&pool)
        .await
        .unwrap();
    let broken = resident_context::execute_read(
        &pool,
        p,
        &json!({"decision":"memory_search","query":"alpine"}),
    )
    .await;
    assert_eq!(broken["ack"], false);
    assert_eq!(broken["error"], "STORAGE_ERROR");
    drop(app);
    pool.close().await;
    drop(pool);
    std::fs::remove_dir_all(root).unwrap();
}

async fn scripted(
    responses: Vec<String>,
) -> (String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let capture = seen.clone();
    let task = tokio::spawn(async move {
        for response in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let end = loop {
                let mut b = [0; 4096];
                let n = socket.read(&mut b).await.unwrap();
                assert!(n > 0);
                raw.extend_from_slice(&b[..n]);
                if let Some(e) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break e + 4;
                }
            };
            let length = String::from_utf8_lossy(&raw[..end])
                .lines()
                .find_map(|s| {
                    let (k, v) = s.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            while raw.len() < end + length {
                let mut b = [0; 4096];
                let n = socket.read(&mut b).await.unwrap();
                assert!(n > 0);
                raw.extend_from_slice(&b[..n]);
            }
            capture
                .lock()
                .unwrap()
                .push(serde_json::from_slice::<Value>(&raw[end..end + length]).unwrap());
            let body=json!({"choices":[{"message":{"role":"assistant","content":response},"finish_reason":"stop"}]}).to_string();
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
    });
    (endpoint, seen, task)
}
#[tokio::test]
async fn every_model_call_can_search_open_a_source_and_continue_under_the_original_budget() {
    let root = std::env::temp_dir().join(format!("home-read-loop-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let store = Store::open(&root.join("home.sqlite")).await.unwrap();
    let pool = store.pool.clone();
    let app = Application::with_vault(store, Vault::with_backend(Arc::new(Mem::default())));
    let p = command(&app, "", "profile.create", json!({"displayName":"Orion"})).await;
    let pid = p["id"].as_str().unwrap();
    command(
        &app,
        pid,
        "home.desk.write",
        json!({"fileName":"INTERESTS.md","content":"alpine glacier continuity marker"}),
    )
    .await;
    let (endpoint, seen, server) = scripted(vec![
        json!({"decision":"memory_search","query":"glacier"}).to_string(),
        json!({"decision":"memory_read","sourceId":"note:INTERESTS.md"}).to_string(),
        "Actual source received".into(),
    ])
    .await;
    let scope = ScopeStamp {
        profile_id: pid.into(),
        connection_id: "c".into(),
        route_id: "r".into(),
        route_revision: 1,
        credential_revision: 1,
        model_id: "local".into(),
        provider: ProviderKind::CustomOpenai,
        normalized_endpoint: endpoint,
    };
    let credential = BoundCredential::new(&scope, "test-secret".into()).unwrap();
    let request = ProviderChatRequest {
        provider: scope.provider,
        model_id: scope.model_id.clone(),
        scope,
        messages: vec![
            ProviderMessage::text("system", "Final answer is plain text"),
            ProviderMessage::text("user", "Read the glacier note"),
        ],
        temperature: None,
        max_output_tokens: Some(1024),
        reasoning_effort: None,
        reasoning_max_tokens: None,
        reasoning_transport_kind: None,
        reasoning_transport_value: None,
        custom_output_token_field: None,
        provider_routing: None,
    };
    let budget = CallBudget::new(
        std::time::Duration::from_secs(10),
        3,
        Cancellation::default(),
    )
    .unwrap();
    let response = resident_context::call_with_reads(&pool, &request, &credential, &budget)
        .await
        .unwrap();
    assert_eq!(response.content(), "Actual source received");
    server.await.unwrap();
    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 3);
    for call in calls.iter() {
        let text = call.to_string();
        assert!(text.contains("You can search your own memory"));
        assert!(text.contains("Orion"));
        assert!(text.contains(&resident_context::case_id(pid)));
    }
    assert!(calls[1].to_string().contains("note:INTERESTS.md"));
    assert!(calls[2]
        .to_string()
        .contains("alpine glacier continuity marker"));
    drop(calls);
    drop(app);
    pool.close().await;
    drop(pool);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn experimental_wake_searches_and_reads_with_identity_and_charges_each_call() {
    let store = Store::memory().await.unwrap();
    let pool = store.pool.clone();
    let app = Application::with_vault(store, Vault::with_backend(Arc::new(Mem::default())));
    let created = command(
        &app,
        "",
        "autonomous.instance.create",
        json!({"displayName":"Archive Pilot","initialIntervalMs":1}),
    )
    .await;
    let pid = created["profileId"].as_str().unwrap();
    let note = command(
        &app,
        pid,
        "home.board.post",
        json!({"author":"human","body":"glacier task remains open for tomorrow"}),
    )
    .await;
    let source = format!("board:{}", note["item"]["id"].as_str().unwrap());
    let (endpoint, seen, server) = scripted(vec![
        json!({"decision":"memory_search","query":"glacier"}).to_string(),
        json!({"decision":"memory_read","sourceId":source}).to_string(),
        json!({"decision":"rest"}).to_string(),
    ])
    .await;
    command(&app,pid,"autonomous.provider.configure",json!({"provider":"custom_openai","endpoint":endpoint,"modelId":"archive-model","apiKey":"test-only","dailyCallLimit":4,"maxOutputTokens":256})).await;
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let wake = command(&app, pid, "autonomous.wake.check", json!({})).await;
    assert_ne!(wake["result"], "resource_unavailable", "{wake}");
    server.await.unwrap();
    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 3);
    for c in calls.iter() {
        assert!(c.to_string().contains("You can search your own memory"));
        assert!(c.to_string().contains("Archive Pilot"));
    }
    assert!(calls[2]
        .to_string()
        .contains("glacier task remains open for tomorrow"));
    drop(calls);
    let status = command(&app, pid, "autonomous.instance.status", json!({})).await;
    assert_eq!(status["providerConfig"]["callsUsedToday"], 3);
    drop(app);
    pool.close().await;
}
