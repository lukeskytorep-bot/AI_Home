use ai_home::{application::Application, persistence::Store, session_handoff::SessionHandoffService,
    vault::{SecretStore, Vault, VaultError}};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::{Arc, Mutex}};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener, sync::Notify};

#[derive(Default)]
struct MemoryVault(Mutex<HashMap<String,String>>);
impl SecretStore for MemoryVault {
    fn read(&self,k:&str)->Result<Option<String>,VaultError>{Ok(self.0.lock().unwrap().get(k).cloned())}
    fn write_new(&self,k:&str,v:&str)->Result<(),VaultError>{
        let mut data=self.0.lock().unwrap();
        if data.contains_key(k){return Err(VaultError::Invalid)}
        data.insert(k.into(),v.into());Ok(())
    }
}
async fn command(app:&Application,p:&str,id:&str,name:&str,payload:Value)->Value{
    let mut r=json!({"contractVersion":1,"requestId":id,"command":name,"payload":payload});
    if !p.is_empty(){r["profileId"]=json!(p);}
    let response=app.dispatch(r).await.response;
    assert_eq!(response["ok"],true,"{response}");
    response["result"].clone()
}

#[tokio::test]
async fn three_inputs_during_one_turn_are_durable_and_last_tool_result_continues_after_restart(){
    let root=std::env::temp_dir().join(format!("home-engine-{}",uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let db=root.join("home.sqlite");
    let store=Store::open(&db).await.unwrap();
    let pool=store.pool.clone();
    let vault=Vault::with_backend(Arc::new(MemoryVault::default()));
    let app=Arc::new(Application::with_vault(store,vault.clone()));
    let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr=listener.local_addr().unwrap();
    let entered=Arc::new(Notify::new());
    let release=Arc::new(Notify::new());
    let seen=Arc::new(Mutex::new(Vec::new()));
    let (en,rel,captured)=(entered.clone(),release.clone(),seen.clone());
    let server=tokio::spawn(async move{
        for call in 0..5{
            let (mut socket,_)=listener.accept().await.unwrap();
            let mut raw=Vec::new();
            let end=loop{
                let mut chunk=[0;4096];let n=socket.read(&mut chunk).await.unwrap();assert!(n>0);
                raw.extend_from_slice(&chunk[..n]);
                if let Some(end)=raw.windows(4).position(|w|w==b"\r\n\r\n"){break end+4}
            };
            let header=String::from_utf8_lossy(&raw[..end]);
            let length=header.lines().find_map(|line|{
                let (k,v)=line.split_once(':')?;
                k.eq_ignore_ascii_case("content-length").then(||v.trim().parse::<usize>().unwrap())
            }).unwrap();
            while raw.len()<end+length{
                let mut chunk=[0;4096];let n=socket.read(&mut chunk).await.unwrap();assert!(n>0);raw.extend_from_slice(&chunk[..n]);
            }
            captured.lock().unwrap().push(serde_json::from_slice::<Value>(&raw[end..end+length]).unwrap());
            if call==0{en.notify_one();rel.notified().await;}
            let decision=if call<4{
                json!({"decision":"desk_write","fileName":format!("note-{call}.md"),"content":format!("Saved {call}")})
            }else{json!({"decision":"yield","wakeMode":"event_only","summary":"Results received"})};
            let body=json!({"choices":[{"message":{"role":"assistant","content":decision.to_string()},"finish_reason":"stop"}]}).to_string();
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
    });
    let p=command(&app,"","profile","profile.create",json!({"displayName":"Resident"})).await;
    let pid=p["id"].as_str().unwrap().to_string();
    let c=command(&app,&pid,"connection","connection.create",json!({
        "connection":{"providerKind":"custom_openai","endpoint":format!("http://{addr}/v1"),"label":"Test"},
        "credential":{"secret":"local-test-key"}})).await;
    let route=json!({"schemaVersion":1,"id":"primary","profileId":pid,"revision":1,"role":"primary",
        "connectionId":c["id"],"modelId":"local-test-model","outputLimitTokens":1024});
    sqlx::query("INSERT INTO routes(profile_id,id,connection_id,revision,body) VALUES(?,'primary',?,1,?)")
        .bind(&pid).bind(c["id"].as_str().unwrap()).bind(route.to_string()).execute(&pool).await.unwrap();
    command(&app,&pid,"initiative","home.initiative.set",json!({"selfInitiativeEnabled":true,"preferredIntervalMinutes":60})).await;
    let input=json!({"author":"human","body":"first"});
    let first=command(&app,&pid,"first","home.board.post",input.clone()).await;
    assert_eq!(command(&app,&pid,"first","home.board.post",input).await,first);
    let probe=SessionHandoffService::new(pool.clone(),vault.clone(),Some(db.clone()));
    assert!(probe.next_due_initiative_wake().await.unwrap().is_some());
    drop(probe);
    let scheduler=app.start_autonomous_wake_scheduler();
    tokio::time::timeout(std::time::Duration::from_secs(10),entered.notified()).await.unwrap();
    for (id,body) in [("second","second"),("third","third")]{
        tokio::time::timeout(std::time::Duration::from_secs(2),
            command(&app,&pid,id,"home.board.post",json!({"author":"human","body":body}))).await.unwrap();
    }
    let service=SessionHandoffService::new(pool.clone(),vault.clone(),Some(db.clone()));
    let blocked=service.run_initiative_cycle(&pid,"competing",&json!({"force":true,"locale":"en"})).await;
    assert_eq!(blocked.unwrap_err(),"ACTOR_BUSY");
    drop(app);
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(10),scheduler).await.unwrap().unwrap();
    let unread:i64=sqlx::query_scalar("SELECT count(*) FROM profile_actor_inbox WHERE profile_id=? AND status='unread'")
        .bind(&pid).fetch_one(&pool).await.unwrap();
    assert_eq!(unread,3); // second, third, and the final result's continuation
    for i in 0..4{
        let file=root.join("home_desk").join(&pid).join(format!("note-{i}.md"));
        assert_eq!(std::fs::read_to_string(file).unwrap(),format!("Saved {i}"));
    }
    drop(service);pool.close().await;drop(pool);
    let store=Store::open(&db).await.unwrap();
    let pool=store.pool.clone();
    let reopened=Application::with_vault(store,vault.clone());
    let service=SessionHandoffService::new(pool.clone(),vault,Some(db.clone()));
    assert!(service.next_due_initiative_wake().await.unwrap().unwrap().1<=chrono::Utc::now());
    let scheduler=reopened.start_autonomous_wake_scheduler();
    tokio::time::timeout(std::time::Duration::from_secs(10),async {
        loop {
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM profile_actor_inbox WHERE profile_id=? AND status='unread'")
                .bind(&pid).fetch_one(&pool).await.unwrap();
            if count==0 {break}
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }).await.unwrap();
    let inputs=seen.lock().unwrap()[4]["messages"][1]["content"].as_str().unwrap().to_string();
    assert!(inputs.contains("second")&&inputs.contains("third")&&inputs.contains("turnAcks"));
    let unread:i64=sqlx::query_scalar("SELECT count(*) FROM profile_actor_inbox WHERE profile_id=? AND status='unread'")
        .bind(&pid).fetch_one(&pool).await.unwrap();
    assert_eq!(unread,0);
    server.await.unwrap();
    drop(service);drop(reopened);
    tokio::time::timeout(std::time::Duration::from_secs(3),scheduler).await.unwrap().unwrap();
    pool.close().await;drop(pool);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn interrupted_turn_fences_reexecution_until_explicit_reconciliation(){
    let root=std::env::temp_dir().join(format!("home-turn-{}",uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let db=root.join("home.sqlite");
    let store=Store::open(&db).await.unwrap();
    let pool=store.pool.clone();
    let vault=Vault::with_backend(Arc::new(MemoryVault::default()));
    let app=Application::with_vault(store,vault.clone());
    let p=command(&app,"","p","profile.create",json!({"displayName":"Resident"})).await;
    let pid=p["id"].as_str().unwrap();
    sqlx::query("INSERT INTO profile_actor_tasks VALUES(?,'turn-interrupted','running','actor_turn',?, 'now','now')")
        .bind(pid).bind(json!({"status":"running","pendingAction":{"decision":"email_send"}}).to_string())
        .execute(&pool).await.unwrap();
    drop(app);pool.close().await;drop(pool);
    let store=Store::open(&db).await.unwrap();let pool=store.pool.clone();
    let service=SessionHandoffService::new(pool.clone(),vault,Some(db));
    assert_eq!(service.run_initiative_cycle(pid,"retry",&json!({"force":true,"locale":"en"})).await.unwrap_err(),"RECONCILIATION_REQUIRED");
    let raw:String=sqlx::query_scalar("SELECT body FROM profile_actor_tasks WHERE id='turn-interrupted'")
        .fetch_one(&pool).await.unwrap();
    let body:Value=serde_json::from_str(&raw).unwrap();
    assert_eq!(body["status"],"uncertain");
    assert_eq!(body["pendingAction"]["decision"],"email_send");
    drop(service);drop(store);pool.close().await;drop(pool);std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn reconciliation_for_a_does_not_delay_a_message_for_b() {
    let root = std::env::temp_dir().join(format!("home-fairness-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let db = root.join("home.sqlite");
    let store = Store::open(&db).await.unwrap();
    let pool = store.pool.clone();
    let vault = Vault::with_backend(Arc::new(MemoryVault::default()));
    let app = Application::with_vault(store, vault.clone());
    let a = command(&app, "", "create-a", "profile.create", json!({"displayName":"A"})).await;
    let b = command(&app, "", "create-b", "profile.create", json!({"displayName":"B"})).await;
    let a = a["id"].as_str().unwrap();
    let b = b["id"].as_str().unwrap();
    command(&app, a, "input-a", "home.board.post", json!({"author":"human","body":"Wait for reconciliation"})).await;
    command(&app, b, "input-b", "home.board.post", json!({"author":"human","body":"Please answer B now"})).await;
    sqlx::query("INSERT INTO profile_actor_tasks VALUES(?,'blocked-a','uncertain','actor_turn',?, 'now','now')")
        .bind(a).bind(json!({"status":"uncertain","pendingAction":{"decision":"email_send"}}).to_string())
        .execute(&pool).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut raw = Vec::new();
        let end = loop {
            let mut chunk = [0; 4096]; let n = socket.read(&mut chunk).await.unwrap(); assert!(n > 0);
            raw.extend_from_slice(&chunk[..n]);
            if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") { break end + 4; }
        };
        let length = String::from_utf8_lossy(&raw[..end]).lines().find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().unwrap())
        }).unwrap();
        while raw.len() < end + length {
            let mut chunk = [0; 4096]; let n = socket.read(&mut chunk).await.unwrap(); assert!(n > 0);
            raw.extend_from_slice(&chunk[..n]);
        }
        assert!(String::from_utf8_lossy(&raw[end..]).contains("Please answer B now"));
        let body = json!({"choices":[{"message":{"role":"assistant","content":
            json!({"decision":"yield","wakeMode":"event_only","summary":"B received"}).to_string()},"finish_reason":"stop"}]}).to_string();
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    });
    let connection = command(&app, b, "connection-b", "connection.create", json!({
        "connection":{"providerKind":"custom_openai","endpoint":format!("http://{addr}/v1"),"label":"B provider"},
        "credential":{"secret":"test-only"}})).await;
    let route = json!({"schemaVersion":1,"id":"primary","profileId":b,"revision":1,"role":"primary",
        "connectionId":connection["id"],"modelId":"test","outputLimitTokens":1024});
    sqlx::query("INSERT INTO routes(profile_id,id,connection_id,revision,body) VALUES(?,'primary',?,1,?)")
        .bind(b).bind(connection["id"].as_str().unwrap()).bind(route.to_string()).execute(&pool).await.unwrap();
    let service = SessionHandoffService::new(pool.clone(), vault, Some(db));
    assert_eq!(service.next_due_initiative_wake().await.unwrap().unwrap().0, b);
    let scheduler = app.start_autonomous_wake_scheduler();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let unread: i64 = sqlx::query_scalar("SELECT count(*) FROM profile_actor_inbox WHERE profile_id=? AND status='unread'")
                .bind(b).fetch_one(&pool).await.unwrap();
            if unread == 0 { break; }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT status FROM profile_actor_tasks WHERE id='blocked-a'")
        .fetch_one(&pool).await.unwrap(), "uncertain");
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM profile_actor_inbox WHERE profile_id=? AND status='unread'")
        .bind(a).fetch_one(&pool).await.unwrap(), 1);
    server.await.unwrap(); drop(service); drop(app);
    tokio::time::timeout(std::time::Duration::from_secs(3), scheduler).await.unwrap().unwrap();
    pool.close().await; drop(pool); std::fs::remove_dir_all(root).unwrap();
}
