//! Durable ingress and results for a resident. Callers commit the event together
//! with its source record, so a replay cannot acknowledge only half the write.
use chrono::Utc;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Sqlite, Transaction};

pub(crate) async fn enqueue(
    tx: &mut Transaction<'_, Sqlite>,
    profile: &str,
    kind: &str,
    source: &str,
    identity: &str,
    summary: &str,
    data: &Value,
) -> Result<String, sqlx::Error> {
    let digest = Sha256::digest(json!([profile, kind, source, identity]).to_string().as_bytes());
    let id = format!("evt_{digest:x}");
    let created = Utc::now().to_rfc3339();
    let safe_data=if matches!(kind,"tool_result"|"async_task_result"){crate::memory_receipts::reference_only(data)}else{data.clone()};
    let body = json!({
        "schemaVersion":1, "id":id, "profileId":profile, "status":"unread",
        "eventKind":kind, "source":source, "summary":summary, "caseId":crate::resident_context::case_id(profile),
        "data":safe_data, "createdAt":created
    });
    sqlx::query("INSERT OR IGNORE INTO profile_actor_inbox(profile_id,id,status,event_kind,body,created_at) VALUES(?,?,'unread',?,?,?)")
        .bind(profile).bind(&id).bind(kind).bind(body.to_string()).bind(created)
        .execute(&mut **tx).await?;
    Ok(id)
}

pub(crate) async fn complete_task(
    pool: &sqlx::SqlitePool,
    profile: &str,
    task: &str,
    status: &str,
    summary: &str,
    data: &Value,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let now = Utc::now().to_rfc3339();
    // A worker returning after restore/recovery must not overwrite uncertain.
    let changed = sqlx::query("UPDATE profile_actor_tasks SET status=?,body=json_set(body,'$.status',?,'$.result',json(?),'$.summary',?,'$.updatedAt',?),updated_at=? WHERE profile_id=? AND id=? AND status IN ('queued','running')")
        .bind(status).bind(status).bind(data.to_string()).bind(summary).bind(&now)
        .bind(&now).bind(profile).bind(task).execute(&mut *tx).await?;
    if changed.rows_affected() == 1 {
        enqueue(&mut tx, profile, "async_task_result", "tool", task, summary, data).await?;
    }
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistence::Store;

    #[tokio::test]
    async fn rollback_retry_and_profile_scope_keep_one_event_and_the_actual_result() {
        let store = Store::memory().await.unwrap();
        for p in ["a", "b"] {
            sqlx::query("INSERT INTO profiles(id,revision,body) VALUES(?,1,'{}')")
                .bind(p).execute(&store.pool).await.unwrap();
        }
        let mut tx = store.pool.begin().await.unwrap();
        let data = json!({"messageId":"m","body":"message"});
        enqueue(&mut tx,"a","email_message","imap","m","New mail",&data).await.unwrap();
        tx.rollback().await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM profile_actor_inbox")
            .fetch_one(&store.pool).await.unwrap();
        assert_eq!(count,0);
        for p in ["a","a","b"] {
            let mut tx = store.pool.begin().await.unwrap();
            enqueue(&mut tx,p,"email_message","imap","m","New mail",&data).await.unwrap();
            tx.commit().await.unwrap();
        }
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM profile_actor_inbox")
            .fetch_one(&store.pool).await.unwrap();
        assert_eq!(count,2);

        sqlx::query("INSERT INTO profile_actor_tasks VALUES('a','task','running','web_search_async','{}','now','now')")
            .execute(&store.pool).await.unwrap();
        let result = json!({"taskId":"task","ok":true,"results":[{"url":"https://example.test/","title":"Result"}]});
        complete_task(&store.pool,"a","task","completed","Search complete",&result).await.unwrap();
        complete_task(&store.pool,"a","task","failed","late duplicate",&json!({"ok":false})).await.unwrap();
        let saved: String = sqlx::query_scalar("SELECT body FROM profile_actor_tasks WHERE id='task'")
            .fetch_one(&store.pool).await.unwrap();
        let saved: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(saved["result"],result);
        let saved: String = sqlx::query_scalar("SELECT body FROM profile_actor_inbox WHERE event_kind='async_task_result'")
            .fetch_one(&store.pool).await.unwrap();
        assert_eq!(serde_json::from_str::<Value>(&saved).unwrap()["data"],result);
        store.pool.close().await;
    }
}
