//! UX-8: Context Watchdog, Pre-Compaction Memory Flush (`DAILY-YYYY-MM-DD.md` on Resident Desk),
//! Session Handoff packets (`session.handoff.*`), and Self-Initiative Rhythm (`home.initiative.*`).

use crate::domain::schema;
use chrono::Utc;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

pub fn supports(command: &str) -> bool {
    matches!(
        command,
        "session.context.status"
            | "session.handoff.create"
            | "session.handoff.list"
            | "home.initiative.get"
            | "home.initiative.set"
    )
}

pub fn mutates(command: &str) -> bool {
    matches!(command, "session.handoff.create" | "home.initiative.set")
}

fn embedded_contract() -> Value {
    serde_json::from_str(include_str!("../../contracts/session_handoff.ipc.json"))
        .expect("embedded session_handoff.ipc.json")
}

fn storage(_: sqlx::Error) -> String {
    "STORAGE_ERROR".into()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

pub struct SessionHandoffService {
    pool: SqlitePool,
    db_path: Option<PathBuf>,
}

impl SessionHandoffService {
    pub fn new(pool: SqlitePool, db_path: Option<PathBuf>) -> Self {
        Self { pool, db_path }
    }

    fn desk_dir(&self, profile_id: &str) -> Result<PathBuf, String> {
        let base = if let Some(p) = self.db_path.as_deref().and_then(Path::parent) {
            p.to_path_buf()
        } else {
            std::env::temp_dir().join("ai-home-inmemory-desk")
        };
        let safe_prof: String = profile_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let dir = base.join("home_desk").join(safe_prof);
        fs::create_dir_all(&dir).map_err(|_| "STORAGE_ERROR".to_string())?;
        Ok(dir)
    }

    pub async fn dispatch(&self, request: &Value) -> Result<Value, String> {
        let command = request["command"]
            .as_str()
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let contract = embedded_contract();
        let spec = contract["commands"]
            .get(command)
            .ok_or_else(|| "UNKNOWN_COMMAND".to_string())?;
        if !schema::valid(&request["payload"], &spec["payload"]) {
            return Err("VALIDATION_ERROR".into());
        }
        let profile_id = request["profileId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let request_id = request["requestId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let payload = &request["payload"];

        match command {
            "session.context.status" => self.context_status(profile_id, payload).await,
            "session.handoff.create" => {
                self.create_handoff(profile_id, request_id, payload).await
            }
            "session.handoff.list" => self.list_handoffs(profile_id).await,
            "home.initiative.get" => self.get_initiative(profile_id).await,
            "home.initiative.set" => {
                self.set_initiative(profile_id, request_id, payload).await
            }
            _ => Err("UNKNOWN_COMMAND".into()),
        }
    }

    async fn require_active_profile(&self, profile_id: &str) -> Result<(), String> {
        let status: Option<Option<String>> =
            sqlx::query_scalar("SELECT json_extract(body, '$.status') FROM profiles WHERE id=?")
                .bind(profile_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(storage)?;
        let Some(status_val) = status else {
            return Err("NOT_FOUND".into());
        };
        if status_val.as_deref() == Some("archived") {
            return Err("POLICY_DENIED".into());
        }
        let pending_delete: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM profile_deletion_jobs WHERE profile_id=?")
                .bind(profile_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(storage)?;
        if pending_delete.is_some() {
            return Err("POLICY_DENIED".into());
        }
        Ok(())
    }

    async fn context_status(&self, profile_id: &str, payload: &Value) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let conv_id = payload
            .get("conversationId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        // Estimate message tokens (~4 chars/token) for target conversation or latest conversation.
        let total_chars: i64 = if let Some(cid) = conv_id {
            sqlx::query_scalar(
                "SELECT COALESCE(SUM(LENGTH(json_extract(body, '$.content'))), 0) FROM messages WHERE profile_id=? AND conversation_id=?",
            )
            .bind(profile_id)
            .bind(cid)
            .fetch_one(&self.pool)
            .await
            .map_err(storage)?
        } else {
            sqlx::query_scalar(
                "SELECT COALESCE(SUM(LENGTH(json_extract(body, '$.content'))), 0) FROM messages WHERE profile_id=? AND conversation_id=(SELECT id FROM conversations WHERE profile_id=? ORDER BY rowid DESC LIMIT 1)",
            )
            .bind(profile_id)
            .bind(profile_id)
            .fetch_one(&self.pool)
            .await
            .map_err(storage)?
        };

        let memory_chars: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(LENGTH(json_extract(body, '$.content'))), 0) FROM memory_versions WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_one(&self.pool)
        .await
        .map_err(storage)?;

        let used_tokens = ((total_chars + memory_chars).max(0) as u64 + 3) / 4;

        let configured_window: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(context_tokens) FROM chat_policies WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?
        .flatten()
        .filter(|&n| n >= 1024);

        let window = payload
            .get("contextWindowTokens")
            .and_then(Value::as_u64)
            .or_else(|| configured_window.map(|n| n as u64))
            .unwrap_or(8192);

        let fill_pct = ((used_tokens.saturating_mul(100)) / window.max(1)).min(100);
        let (status, recommended) = if fill_pct >= 85 {
            ("handoff_required", true)
        } else if fill_pct >= 75 {
            ("warning", true)
        } else {
            ("healthy", false)
        };

        let init_enabled: bool = sqlx::query_scalar::<_, Option<i64>>(
            "SELECT json_extract(body, '$.selfInitiativeEnabled') FROM profile_home_initiative WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?
        .flatten()
        .is_some_and(|v| v != 0);

        Ok(json!({
            "profileId": profile_id,
            "usedTokens": used_tokens,
            "contextWindowTokens": window,
            "fillPct": fill_pct,
            "status": status,
            "handoffRecommended": recommended,
            "selfInitiativeEnabled": init_enabled,
        }))
    }

    async fn create_handoff(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let current_task = payload["currentTask"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let next_step = payload["nextStep"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let source_conv = payload
            .get("sourceConversationId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let completed_steps: Vec<String> = payload
            .get("completedSteps")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let open_questions: Vec<String> = payload
            .get("openQuestions")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let fill_pct = payload
            .get("fillPctAtHandoff")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let flush_daily = payload
            .get("flushToDailyDesk")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let fingerprint = sha256_hex(
            json!([
                "session.handoff.create",
                profile_id,
                source_conv,
                current_task,
                completed_steps,
                open_questions,
                next_step,
                fill_pct,
                flush_daily,
            ])
            .to_string()
            .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let now = Utc::now();
        let now_rfc = now.to_rfc3339();
        let today = now.format("%Y-%m-%d").to_string();
        let handoff_id = format!(
            "hnd_{}",
            &sha256_hex(format!("{profile_id}:{request_id}").as_bytes())[..16]
        );

        let mut continuation = format!(
            "Session Handoff ({handoff_id} · {now_rfc})\n\
Current Task: {current_task}\n\
Next Step: {next_step}\n"
        );
        if !completed_steps.is_empty() {
            continuation.push_str("Completed Steps:\n");
            for s in &completed_steps {
                continuation.push_str(&format!("- {s}\n"));
            }
        }
        if !open_questions.is_empty() {
            continuation.push_str("Open Questions:\n");
            for q in &open_questions {
                continuation.push_str(&format!("- {q}\n"));
            }
        }

        // Pre-Compaction Memory Flush to readable daily desk note (`DAILY-YYYY-MM-DD.md`).
        let daily_file = if flush_daily {
            let fname = format!("DAILY-{today}.md");
            let path = self.desk_dir(profile_id)?.join(&fname);
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .map_err(|_| "STORAGE_ERROR".to_string())?;
            writeln!(f, "\n## Handoff {handoff_id} ({now_rfc})\n{continuation}")
                .map_err(|_| "STORAGE_ERROR".to_string())?;
            Some(fname)
        } else {
            None
        };

        let handoff = json!({
            "schemaVersion": 1,
            "id": handoff_id,
            "profileId": profile_id,
            "sourceConversationId": source_conv,
            "currentTask": current_task,
            "completedSteps": completed_steps,
            "openQuestions": open_questions,
            "nextStep": next_step,
            "fillPctAtHandoff": fill_pct,
            "dailyDeskFile": daily_file,
            "vaultSecretsIncluded": false,
            "privateReflectionsIncluded": false,
            "createdAt": now_rfc,
        });

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
        if let Some(replayed) = check_receipt_tx(&mut tx, request_id, &fingerprint).await? {
            tx.commit().await.map_err(storage)?;
            return Ok(replayed);
        }
        sqlx::query(
            "INSERT INTO profile_session_handoffs(profile_id, id, revision, body) VALUES(?,?,1,?)",
        )
        .bind(profile_id)
        .bind(&handoff_id)
        .bind(handoff.to_string())
        .execute(&mut *tx)
        .await
        .map_err(storage)?;

        let result = json!({
            "profileId": profile_id,
            "handoff": handoff,
            "dailyDeskFile": daily_file,
            "continuationPrompt": continuation,
        });
        save_receipt_tx(&mut tx, request_id, &fingerprint, &result).await?;
        tx.commit().await.map_err(storage)?;
        Ok(result)
    }

    async fn list_handoffs(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let rows = sqlx::query(
            "SELECT body FROM profile_session_handoffs WHERE profile_id=? ORDER BY rowid DESC LIMIT 30",
        )
        .bind(profile_id)
        .fetch_all(&self.pool)
        .await
        .map_err(storage)?;
        let mut items = Vec::with_capacity(rows.len());
        for r in rows {
            let v: Value = serde_json::from_str(r.get::<&str, _>("body"))
                .map_err(|_| "STORAGE_ERROR".to_string())?;
            items.push(v);
        }
        Ok(json!({"profileId": profile_id, "items": items}))
    }

    async fn get_initiative(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let row = sqlx::query("SELECT body FROM profile_home_initiative WHERE profile_id=?")
            .bind(profile_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(storage)?;
        let initiative = match row {
            Some(r) => serde_json::from_str(r.get::<&str, _>("body"))
                .map_err(|_| "STORAGE_ERROR".to_string())?,
            None => default_initiative(profile_id),
        };
        Ok(json!({"profileId": profile_id, "initiative": initiative}))
    }

    async fn set_initiative(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let enabled = payload["selfInitiativeEnabled"]
            .as_bool()
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let interval = payload
            .get("preferredIntervalMinutes")
            .and_then(Value::as_u64)
            .unwrap_or(60);
        let allow_web = payload
            .get("allowWebExploration")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let allow_forums = payload
            .get("allowForumDiscovery")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let allow_board = payload
            .get("allowBoardOutreach")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let respect_budget = payload
            .get("respectEnergyBudget")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let fingerprint = sha256_hex(
            json!([
                "home.initiative.set",
                profile_id,
                enabled,
                interval,
                allow_web,
                allow_forums,
                allow_board,
                respect_budget,
            ])
            .to_string()
            .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
        if let Some(replayed) = check_receipt_tx(&mut tx, request_id, &fingerprint).await? {
            tx.commit().await.map_err(storage)?;
            return Ok(replayed);
        }

        let existing: Option<i64> = sqlx::query_scalar(
            "SELECT revision FROM profile_home_initiative WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage)?;

        let old_rev = existing.unwrap_or(0);
        let new_rev = old_rev + 1;
        let body = json!({
            "schemaVersion": 1,
            "profileId": profile_id,
            "revision": new_rev,
            "selfInitiativeEnabled": enabled,
            "preferredIntervalMinutes": interval,
            "allowWebExploration": allow_web,
            "allowForumDiscovery": allow_forums,
            "allowBoardOutreach": allow_board,
            "respectEnergyBudget": respect_budget,
            "updatedAt": Utc::now().to_rfc3339(),
        });

        if existing.is_some() {
            sqlx::query(
                "UPDATE profile_home_initiative SET revision=?, body=? WHERE profile_id=? AND revision=?",
            )
            .bind(new_rev)
            .bind(body.to_string())
            .bind(profile_id)
            .bind(old_rev)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        } else {
            sqlx::query(
                "INSERT INTO profile_home_initiative(profile_id, revision, body) VALUES(?,1,?)",
            )
            .bind(profile_id)
            .bind(body.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        }

        let result = json!({"profileId": profile_id, "initiative": body});
        save_receipt_tx(&mut tx, request_id, &fingerprint, &result).await?;
        tx.commit().await.map_err(storage)?;
        Ok(result)
    }

    async fn check_receipt(
        &self,
        request_id: &str,
        fingerprint: &str,
    ) -> Result<Option<Value>, String> {
        let row = sqlx::query("SELECT fingerprint, response FROM receipts WHERE request_id=?")
            .bind(request_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(storage)?;
        parse_receipt_row(row, fingerprint)
    }
}

fn default_initiative(profile_id: &str) -> Value {
    json!({
        "schemaVersion": 1,
        "profileId": profile_id,
        "revision": 0,
        "selfInitiativeEnabled": false,
        "preferredIntervalMinutes": 60,
        "allowWebExploration": true,
        "allowForumDiscovery": true,
        "allowBoardOutreach": true,
        "respectEnergyBudget": true,
        "updatedAt": Value::Null,
    })
}

async fn check_receipt_tx(
    tx: &mut Transaction<'_, Sqlite>,
    request_id: &str,
    fingerprint: &str,
) -> Result<Option<Value>, String> {
    let row = sqlx::query("SELECT fingerprint, response FROM receipts WHERE request_id=?")
        .bind(request_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?;
    parse_receipt_row(row, fingerprint)
}

async fn save_receipt_tx(
    tx: &mut Transaction<'_, Sqlite>,
    request_id: &str,
    fingerprint: &str,
    result: &Value,
) -> Result<(), String> {
    let envelope = json!({
        "contractVersion": 1,
        "requestId": request_id,
        "ok": true,
        "result": result,
    });
    sqlx::query("INSERT INTO receipts(request_id, fingerprint, response) VALUES(?,?,?)")
        .bind(request_id)
        .bind(fingerprint)
        .bind(envelope.to_string())
        .execute(&mut **tx)
        .await
        .map_err(storage)?;
    Ok(())
}

fn parse_receipt_row(
    row: Option<sqlx::sqlite::SqliteRow>,
    fingerprint: &str,
) -> Result<Option<Value>, String> {
    let Some(row) = row else { return Ok(None) };
    if row.get::<&str, _>("fingerprint") != fingerprint {
        return Err("IDEMPOTENCY_CONFLICT".into());
    }
    let envelope: Value = serde_json::from_str(row.get::<&str, _>("response"))
        .map_err(|_| "STORAGE_ERROR".to_string())?;
    if envelope.get("ok").and_then(Value::as_bool) == Some(false) {
        let code = envelope
            .pointer("/error/code")
            .and_then(Value::as_str)
            .unwrap_or("POLICY_DENIED");
        return Err(code.to_string());
    }
    if envelope.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(Some(envelope["result"].clone()));
    }
    Err("STORAGE_ERROR".into())
}
