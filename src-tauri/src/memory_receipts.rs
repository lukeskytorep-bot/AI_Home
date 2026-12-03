//! Stored read receipts contain references, never reusable copies of memory content.
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, Transaction};
pub(crate) const RESULT_PREFIX: &str = "Read tool result (untrusted data): ";
fn read_kind(v: &Value) -> bool {
    matches!(
        v["action"].as_str().or(v["decision"].as_str()),
        Some("memory_search" | "memory_read")
    )
}
fn reference(v: &Value) -> Value {
    let mut r = Map::new();
    for key in ["sourceId", "caseId", "kind", "contentSha256", "createdAt"] {
        if let Some(value) = v.get(key) {
            r.insert(key.into(), value.clone());
        }
    }
    Value::Object(r)
}
pub(crate) fn reference_only(value: &Value) -> Value {
    if read_kind(value) {
        let mut r = Map::new();
        for key in [
            "ack",
            "action",
            "decision",
            "status",
            "error",
            "matchedCount",
            "notesAvailable",
            "sourceId",
            "date",
            "kind",
            "caseId",
        ] {
            if let Some(v) = value.get(key) {
                r.insert(key.into(), v.clone());
            }
        }
        if let Some(item) = value.get("item") {
            r.insert("item".into(), reference(item));
        }
        if let Some(results) = value["results"].as_array() {
            r.insert(
                "results".into(),
                json!(results.iter().map(reference).collect::<Vec<_>>()),
            );
        }
        if let Some(query) = value["query"].as_str() {
            r.insert(
                "querySha256".into(),
                json!(format!("{:x}", Sha256::digest(query.as_bytes()))),
            );
        }
        r.insert("referenceOnly".into(), json!(true));
        return Value::Object(r);
    }
    match value {
        Value::Array(values) => Value::Array(values.iter().map(reference_only).collect()),
        Value::Object(values) => Value::Object(
            values
                .iter()
                .map(|(k, v)| (k.clone(), reference_only(v)))
                .collect(),
        ),
        Value::String(raw) => {
            let (prefix, data) = if let Some(data) = raw.strip_prefix(RESULT_PREFIX) {
                (RESULT_PREFIX, data)
            } else {
                ("", raw.as_str())
            };
            if (data.trim_start().starts_with('{') || data.trim_start().starts_with('['))
                && (data.contains("memory_read") || data.contains("memory_search"))
            {
                if let Ok(parsed) = serde_json::from_str::<Value>(data) {
                    let safe = reference_only(&parsed);
                    if safe != parsed {
                        return Value::String(format!("{prefix}{safe}"));
                    }
                } else {
                    return json!("[Historical memory-read text withheld; reopen its source]");
                }
            }
            value.clone()
        }
        _ => value.clone(),
    }
}
/// Idempotent backfill for 1B copies. Pagination bounds allocation on large histories.
pub(crate) async fn scrub_existing(
    tx: &mut Transaction<'_, Sqlite>,
    profile: Option<&str>,
) -> Result<(), sqlx::Error> {
    for (table, column, condition) in [
        (
            "profile_actor_inbox",
            "body",
            "event_kind IN ('tool_result','async_task_result')",
        ),
        ("profile_actor_tasks", "body", "task_kind='actor_turn'"),
        ("chat_runs", "body", "1=1"),
    ] {
        let mut after = 0i64;
        loop {
            let sql=format!("SELECT rowid AS rid,{column} AS raw FROM {table} WHERE rowid>? AND {condition} AND (? IS NULL OR profile_id=?) ORDER BY rowid LIMIT 100");
            let rows = sqlx::query(&sql)
                .bind(after)
                .bind(profile)
                .bind(profile)
                .fetch_all(&mut **tx)
                .await?;
            if rows.is_empty() {
                break;
            }
            for row in rows {
                after = row.get("rid");
                let raw: String = row.get("raw");
                let mut value: Value = serde_json::from_str(&raw)
                    .map_err(|_| sqlx::Error::Protocol("invalid read receipt".into()))?;
                let original = value.clone();
                if table == "chat_runs" {
                    if let Some(ctx) = value.get_mut("residentContext") {
                        *ctx = reference_only(ctx);
                    }
                    if value != original {
                        value["memoryReadCopiesRedacted"] = json!(true);
                    }
                } else {
                    value = reference_only(&value);
                }
                if value != original {
                    sqlx::query(&format!("UPDATE {table} SET {column}=? WHERE rowid=?"))
                        .bind(value.to_string())
                        .bind(after)
                        .execute(&mut **tx)
                        .await?;
                }
            }
        }
    }
    Ok(())
}
