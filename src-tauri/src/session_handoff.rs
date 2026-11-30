//! UX-8 + UX-8 Fix 1: Context Watchdog, Pre-Compaction Memory Flush (`DAILY-YYYY-MM-DD.md`
//! on Resident Desk), Session Handoff packets (`session.handoff.*`), Self-Initiative Rhythm
//! (`home.initiative.*`), and autonomous Home Wake Cycle (`home.initiative.run_cycle`).

use crate::{
    domain::schema,
    home_life::HomeLifeService,
    providers::{
        transport::{BoundCredential, CallBudget, HttpTransport},
        ProviderChatRequest, ProviderKind, ProviderMessage, ScopeStamp,
    },
    vault::Vault,
    web_sense::WebSenseService,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Notify;

pub fn supports(command: &str) -> bool {
    matches!(
        command,
        "session.context.status"
            | "session.handoff.create"
            | "session.handoff.list"
            | "home.initiative.get"
            | "home.initiative.set"
            | "home.initiative.run_cycle"
            | "actor.inbox.list"
            | "actor.event.enqueue"
    )
}

pub fn mutates(command: &str) -> bool {
    matches!(
        command,
        "session.handoff.create"
            | "home.initiative.set"
            | "home.initiative.run_cycle"
            | "actor.event.enqueue"
    )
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

fn parse_provider_kind(v: &str) -> Option<ProviderKind> {
    match v {
        "openrouter" => Some(ProviderKind::Openrouter),
        "openai" => Some(ProviderKind::Openai),
        "google" => Some(ProviderKind::Google),
        "anthropic" => Some(ProviderKind::Anthropic),
        "custom_openai" => Some(ProviderKind::CustomOpenai),
        _ => None,
    }
}

pub fn sanitize_profile_dir(profile_id: &str) -> String {
    profile_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// P3-2: Best-effort cleanup of per-profile disk directories (`home_desk/`, `capsules/`)
/// after `profile.delete.permanent` commits cleanly.
pub fn cleanup_profile_disk_dirs(db_path: Option<&Path>, profile_id: &str) {
    let base = if let Some(p) = db_path.and_then(Path::parent) {
        p.to_path_buf()
    } else {
        return;
    };
    let safe_prof = sanitize_profile_dir(profile_id);
    if safe_prof.is_empty() {
        return;
    }
    let _ = fs::remove_dir_all(base.join("home_desk").join(&safe_prof));
    let _ = fs::remove_dir_all(base.join("capsules").join(&safe_prof));
}

pub struct SessionHandoffService {
    pool: SqlitePool,
    vault: Vault,
    db_path: Option<PathBuf>,
    wake_notify: Option<Arc<Notify>>,
}

impl SessionHandoffService {
    pub fn new(pool: SqlitePool, vault: Vault, db_path: Option<PathBuf>) -> Self {
        Self {
            pool,
            vault,
            db_path,
            wake_notify: None,
        }
    }

    pub fn with_wake_notify(mut self, notify: Arc<Notify>) -> Self {
        self.wake_notify = Some(notify);
        self
    }

    fn desk_dir(&self, profile_id: &str) -> Result<PathBuf, String> {
        let base = if let Some(p) = self.db_path.as_deref().and_then(Path::parent) {
            p.to_path_buf()
        } else {
            std::env::temp_dir().join("ai-home-inmemory-desk")
        };
        let dir = base.join("home_desk").join(sanitize_profile_dir(profile_id));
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
            "home.initiative.run_cycle" => {
                self.run_initiative_cycle(profile_id, request_id, payload)
                    .await
            }
            "actor.inbox.list" => self.list_actor_inbox(profile_id, payload).await,
            "actor.event.enqueue" => {
                self.enqueue_actor_event(profile_id, request_id, payload)
                    .await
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

        // P3-4: Count only active memory versions linked from active memory_records.
        let memory_chars: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(LENGTH(json_extract(v.body, '$.content'))), 0) \
             FROM memory_records r \
             JOIN memory_versions v \
               ON v.profile_id = r.profile_id \
              AND v.id = json_extract(r.body, '$.activeVersionId') \
             WHERE r.profile_id = ? \
               AND json_extract(r.body, '$.state') = 'active'",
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

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
        if let Some(replayed) = check_receipt_tx(&mut tx, request_id, &fingerprint).await? {
            tx.commit().await.map_err(storage)?;
            return Ok(replayed);
        }

        // P3-1: Perform Pre-Compaction Memory Flush to `DAILY-YYYY-MM-DD.md` inside
        // BEGIN IMMEDIATE after receipt verification so duplicate requests never double-append.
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

        let existing = sqlx::query(
            "SELECT revision, body FROM profile_home_initiative WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage)?;

        let (old_rev, prev_body): (i64, Value) = match &existing {
            Some(r) => (
                r.get("revision"),
                serde_json::from_str(r.get::<&str, _>("body"))
                    .unwrap_or_else(|_| default_initiative(profile_id)),
            ),
            None => (0, default_initiative(profile_id)),
        };

        let now = Utc::now();
        let was_enabled = prev_body["selfInitiativeEnabled"].as_bool().unwrap_or(false);
        let next_wake_at: Value = if enabled {
            if !was_enabled || prev_body["nextWakeAt"].is_null() {
                // Schedule first autonomous wake shortly after opt-in (15 seconds).
                json!((now + Duration::seconds(15)).to_rfc3339())
            } else {
                prev_body["nextWakeAt"].clone()
            }
        } else {
            Value::Null
        };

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
            "nextWakeAt": next_wake_at,
            "lastWakeAt": prev_body.get("lastWakeAt").cloned().unwrap_or(Value::Null),
            "lastDecision": prev_body.get("lastDecision").cloned().unwrap_or(Value::Null),
            "lastActionSummary": prev_body.get("lastActionSummary").cloned().unwrap_or(Value::Null),
            "cyclesCompleted": prev_body.get("cyclesCompleted").and_then(Value::as_u64).unwrap_or(0),
            "updatedAt": now.to_rfc3339(),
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

        // When enabling Self-Initiative Rhythm, best-effort ensure starter forum skills are ready.
        if enabled {
            let hl = HomeLifeService::new(self.pool.clone(), self.db_path.clone());
            let _ = hl
                .dispatch(&json!({
                    "contractVersion": 1,
                    "requestId": format!("init-starters-{request_id}"),
                    "profileId": profile_id,
                    "command": "home.starter_skills.ensure",
                    "payload": {},
                }))
                .await;
        }

        Ok(result)
    }

    async fn list_actor_inbox(&self, profile_id: &str, payload: &Value) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let status_filter = payload
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("all");

        let rows = if status_filter == "all" {
            sqlx::query(
                "SELECT body FROM profile_actor_inbox WHERE profile_id=? ORDER BY rowid DESC LIMIT 50",
            )
            .bind(profile_id)
            .fetch_all(&self.pool)
            .await
            .map_err(storage)?
        } else {
            sqlx::query(
                "SELECT body FROM profile_actor_inbox WHERE profile_id=? AND status=? ORDER BY rowid DESC LIMIT 50",
            )
            .bind(profile_id)
            .bind(status_filter)
            .fetch_all(&self.pool)
            .await
            .map_err(storage)?
        };

        let unread_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM profile_actor_inbox WHERE profile_id=? AND status='unread'",
        )
        .bind(profile_id)
        .fetch_one(&self.pool)
        .await
        .map_err(storage)?;

        let mut items = Vec::with_capacity(rows.len());
        for r in rows {
            let v: Value = serde_json::from_str(r.get::<&str, _>("body"))
                .map_err(|_| "STORAGE_ERROR".to_string())?;
            items.push(v);
        }
        Ok(json!({
            "profileId": profile_id,
            "unreadCount": unread_count,
            "items": items,
        }))
    }

    async fn enqueue_actor_event(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let event_kind = payload["eventKind"]
            .as_str()
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let source = payload["source"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let summary = payload["summary"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let data = payload.get("data").cloned().unwrap_or_else(|| json!({}));

        let fingerprint = sha256_hex(
            json!(["actor.event.enqueue", profile_id, event_kind, source, summary, data])
                .to_string()
                .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let now_rfc = Utc::now().to_rfc3339();
        let event_id = format!(
            "evt_{}",
            &sha256_hex(format!("{profile_id}:{request_id}").as_bytes())[..16]
        );
        let event_body = json!({
            "schemaVersion": 1,
            "id": event_id,
            "profileId": profile_id,
            "status": "unread",
            "eventKind": event_kind,
            "source": source,
            "summary": summary,
            "data": data,
            "createdAt": now_rfc,
        });

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
        if let Some(replayed) = check_receipt_tx(&mut tx, request_id, &fingerprint).await? {
            tx.commit().await.map_err(storage)?;
            return Ok(replayed);
        }

        sqlx::query(
            "INSERT INTO profile_actor_inbox(profile_id, id, status, event_kind, body, created_at) VALUES(?,?,'unread',?,?,?)",
        )
        .bind(profile_id)
        .bind(&event_id)
        .bind(event_kind)
        .bind(event_body.to_string())
        .bind(&now_rfc)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;

        let result = json!({
            "profileId": profile_id,
            "ack": true,
            "eventId": event_id,
            "queued": true,
        });
        save_receipt_tx(&mut tx, request_id, &fingerprint, &result).await?;
        tx.commit().await.map_err(storage)?;

        if let Some(notify) = &self.wake_notify {
            notify.notify_one();
        }
        Ok(result)
    }

    /// Internal helper used by Application (on human board note / A2A receive) and background
    /// async tasks to drop an unread event into `profile_actor_inbox` and wake the scheduler.
    pub async fn enqueue_system_event(
        pool: &SqlitePool,
        wake_notify: Option<&Arc<Notify>>,
        profile_id: &str,
        event_kind: &str,
        source: &str,
        summary: &str,
        data: Value,
    ) {
        let now_rfc = Utc::now().to_rfc3339();
        let event_id = format!(
            "evt_{}",
            &sha256_hex(
                format!("{profile_id}:{event_kind}:{source}:{now_rfc}:{}", uuid::Uuid::new_v4())
                    .as_bytes()
            )[..16]
        );
        let body = json!({
            "schemaVersion": 1,
            "id": event_id,
            "profileId": profile_id,
            "status": "unread",
            "eventKind": event_kind,
            "source": source,
            "summary": summary,
            "data": data,
            "createdAt": now_rfc,
        });
        let inserted = sqlx::query(
            "INSERT OR IGNORE INTO profile_actor_inbox(profile_id, id, status, event_kind, body, created_at) VALUES(?,?,'unread',?,?,?)",
        )
        .bind(profile_id)
        .bind(&event_id)
        .bind(event_kind)
        .bind(body.to_string())
        .bind(&now_rfc)
        .execute(pool)
        .await;
        if inserted.is_ok() {
            if let Some(n) = wake_notify {
                n.notify_one();
            }
        }
    }

    /// Returns the earliest scheduled wake across active, non-archived profiles that have
    /// opted into `selfInitiativeEnabled == true`.
    /// UX-10 Actor Priority: Any opt-in profile with an `'unread'` event in `profile_actor_inbox`
    /// is due IMMEDIATELY (`Utc::now()`), waking it out of `yield` / `event_only` sleep!
    pub async fn next_due_initiative_wake(&self) -> Result<Option<(String, DateTime<Utc>)>, String> {
        let unread_profile: Option<String> = sqlx::query_scalar(
            "SELECT i.profile_id \
             FROM profile_home_initiative i \
             JOIN profiles p ON p.id = i.profile_id \
             JOIN profile_actor_inbox m ON m.profile_id = i.profile_id AND m.status = 'unread' \
             LEFT JOIN profile_deletion_jobs d ON d.profile_id = i.profile_id \
             WHERE d.profile_id IS NULL \
               AND json_extract(p.body, '$.status') != 'archived' \
               AND json_extract(i.body, '$.selfInitiativeEnabled') = 1 \
             ORDER BY m.rowid ASC LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?;

        if let Some(pid) = unread_profile {
            return Ok(Some((pid, Utc::now())));
        }

        let rows = sqlx::query(
            "SELECT i.profile_id, i.body \
             FROM profile_home_initiative i \
             JOIN profiles p ON p.id = i.profile_id \
             LEFT JOIN profile_deletion_jobs d ON d.profile_id = i.profile_id \
             WHERE d.profile_id IS NULL \
               AND json_extract(p.body, '$.status') != 'archived' \
               AND json_extract(i.body, '$.selfInitiativeEnabled') = 1",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage)?;

        let mut earliest: Option<(String, DateTime<Utc>)> = None;
        for row in rows {
            let body: Value = serde_json::from_str(row.get::<&str, _>("body"))
                .map_err(|_| "STORAGE_ERROR".to_string())?;
            let Some(next_str) = body.get("nextWakeAt").and_then(Value::as_str) else {
                continue;
            };
            let Ok(due_at) = DateTime::parse_from_rfc3339(next_str).map(|d| d.with_timezone(&Utc))
            else {
                continue;
            };
            let profile_id: String = row.get("profile_id");
            match &earliest {
                Some((_, best)) if due_at >= *best => {}
                _ => earliest = Some((profile_id, due_at)),
            }
        }
        Ok(earliest)
    }

    /// Executes a single autonomous Home Initiative cycle for a profile:
    /// 1. Checks Energy Budget (if `respectEnergyBudget` is true).
    /// 2. Checks Context Watchdog and runs Pre-Compaction Flush if `fillPct >= 85`.
    /// 3. Builds the Welcome Bootstrap Prompt + Home snapshot and calls the profile's
    ///    configured primary LLM route (via `connections` + `routes` + `Vault`), executing
    ///    the Resident's chosen JSON Home action (`board_post`, `desk_write`, `bookmark_add`,
    ///    `web_search`, `rename`, or `rest`).
    /// 4. If no live LLM provider/credential is configured or reachable, performs a safe
    ///    First-Wake Orientation on cycle 0 (`WELCOME-HOME.md` + warm Home Board greeting)
    ///    so the Resident leaves an authentic first sign of life, then rests on later cycles.
    pub async fn run_initiative_cycle(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let force = payload
            .get("force")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let locale = payload
            .get("locale")
            .and_then(Value::as_str)
            .unwrap_or("pl");

        let fingerprint = sha256_hex(
            json!(["home.initiative.run_cycle", profile_id, force, locale])
                .to_string()
                .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let init_row = sqlx::query("SELECT revision, body FROM profile_home_initiative WHERE profile_id=?")
            .bind(profile_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(storage)?;
        let (init_rev, mut init_body): (i64, Value) = match &init_row {
            Some(r) => (
                r.get("revision"),
                serde_json::from_str(r.get::<&str, _>("body"))
                    .unwrap_or_else(|_| default_initiative(profile_id)),
            ),
            None => (0, default_initiative(profile_id)),
        };

        let enabled = init_body["selfInitiativeEnabled"].as_bool().unwrap_or(false);
        let interval_min = init_body["preferredIntervalMinutes"]
            .as_u64()
            .unwrap_or(60)
            .clamp(10, 1440);
        let allow_web = init_body["allowWebExploration"].as_bool().unwrap_or(true);
        let allow_forums = init_body["allowForumDiscovery"].as_bool().unwrap_or(true);
        let allow_board = init_body["allowBoardOutreach"].as_bool().unwrap_or(true);
        let respect_budget = init_body["respectEnergyBudget"].as_bool().unwrap_or(true);
        let cycles_done = init_body["cyclesCompleted"].as_u64().unwrap_or(0);

        if !enabled && !force {
            return self
                .persist_cycle_result(
                    profile_id,
                    request_id,
                    &fingerprint,
                    init_row.is_some(),
                    init_rev,
                    &mut init_body,
                    false,
                    "skipped",
                    "disabled",
                    if locale == "en" {
                        "Self-Initiative Rhythm is disabled."
                    } else {
                        "Samodzielny rytm jest wyłączony."
                    },
                    None,
                    cycles_done,
                    false,
                )
                .await;
        }

        let now = Utc::now();
        let next_wake_rfc = if enabled {
            Some((now + Duration::minutes(interval_min as i64)).to_rfc3339())
        } else {
            None
        };

        // 1. Respect Energy Budget if configured.
        let ws = WebSenseService::new(self.pool.clone(), self.vault.clone());
        if respect_budget {
            if let Ok(en) = ws
                .dispatch(&json!({
                    "contractVersion": 1,
                    "requestId": format!("init-en-{request_id}"),
                    "profileId": profile_id,
                    "command": "budget.energy.get",
                    "payload": {},
                }))
                .await
            {
                let b = &en["budget"];
                let exhausted = b["dailyRemainingPct"].as_u64() == Some(0)
                    || b["weeklyRemainingPct"].as_u64() == Some(0)
                    || b["monthlyRemainingPct"].as_u64() == Some(0);
                if exhausted {
                    return self
                        .persist_cycle_result(
                            profile_id,
                            request_id,
                            &fingerprint,
                            init_row.is_some(),
                            init_rev,
                            &mut init_body,
                            false,
                            "skipped",
                            "budget_exhausted",
                            if locale == "en" {
                                "Energy budget exhausted; Resident chose to rest until next window."
                            } else {
                                "Budżet energii wyczerpany; mieszkaniec odpoczywa do kolejnego okna."
                            },
                            next_wake_rfc.as_deref(),
                            cycles_done,
                            false,
                        )
                        .await;
                }
            }
        }

        // 2. Context Watchdog auto Pre-Compaction Flush if >= 85%.
        let mut auto_handoff_created = false;
        if let Ok(ctx) = self.context_status(profile_id, &json!({})).await {
            if ctx["fillPct"].as_u64().unwrap_or(0) >= 85 {
                let _ = self
                    .create_handoff(
                        profile_id,
                        &format!("auto-hnd-{request_id}"),
                        &json!({
                            "currentTask": "Autonomous Home Initiative Cycle (auto pre-compaction flush)",
                            "nextStep": "Continue from fresh context window with DAILY desk notes",
                            "fillPctAtHandoff": ctx["fillPct"].as_u64().unwrap_or(85),
                            "flushToDailyDesk": true,
                        }),
                    )
                    .await
                    .map(|_| {
                        auto_handoff_created = true;
                    });
            }
        }

        // 3. Gather Welcome Prompt & Home snapshot.
        let hl = HomeLifeService::new(self.pool.clone(), self.db_path.clone());
        let welcome = hl
            .dispatch(&json!({
                "contractVersion": 1,
                "requestId": format!("init-wlc-{request_id}"),
                "profileId": profile_id,
                "command": "home.welcome.get",
                "payload": {"locale": locale},
            }))
            .await
            .unwrap_or_else(|_| json!({"prompt": ""}));
        let overview = hl
            .dispatch(&json!({
                "contractVersion": 1,
                "requestId": format!("init-ovw-{request_id}"),
                "profileId": profile_id,
                "command": "home.overview.get",
                "payload": {},
            }))
            .await
            .unwrap_or_else(|_| json!({"overview": {}}));
        let board = hl
            .dispatch(&json!({
                "contractVersion": 1,
                "requestId": format!("init-brd-{request_id}"),
                "profileId": profile_id,
                "command": "home.board.list",
                "payload": {},
            }))
            .await
            .unwrap_or_else(|_| json!({"items": []}));

        let resident_name = overview["overview"]["residentName"]
            .as_str()
            .unwrap_or("Resident")
            .to_string();
        let human_name = overview["overview"]["humanName"]
            .as_str()
            .unwrap_or("")
            .to_string();

        // 4. UX-10 Actor Turn Loop: Load unread Mailbox events and run up to 4 non-blocking steps
        //    with instant ACK responses until the Resident explicitly calls `yield` (or `rest`).
        let unread_rows = sqlx::query(
            "SELECT id, body FROM profile_actor_inbox WHERE profile_id=? AND status='unread' ORDER BY rowid ASC LIMIT 10",
        )
        .bind(profile_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let mut inbox_ids: Vec<String> = Vec::with_capacity(unread_rows.len());
        let mut inbox_events: Vec<Value> = Vec::with_capacity(unread_rows.len());
        for r in unread_rows {
            inbox_ids.push(r.get::<String, _>("id"));
            if let Ok(v) = serde_json::from_str::<Value>(r.get::<&str, _>("body")) {
                inbox_events.push(v);
            }
        }

        const MAX_ACTOR_STEPS: usize = 4;
        let mut turn_acks: Vec<Value> = Vec::new();
        let mut final_decision = String::new();
        let mut final_summary = String::new();
        let mut custom_next_wake: Option<Option<String>> = None;
        let mut provider_ran = false;

        for step in 0..MAX_ACTOR_STEPS {
            let Some((provider_decision, tokens_used)) = self
                .ask_profile_provider(
                    profile_id,
                    welcome["prompt"].as_str().unwrap_or(""),
                    &overview["overview"],
                    &board["items"],
                    &inbox_events,
                    &turn_acks,
                    allow_web,
                    allow_forums,
                    allow_board,
                    cycles_done,
                    step,
                )
                .await
            else {
                break;
            };
            provider_ran = true;
            if tokens_used > 0 {
                let _ = ws
                    .dispatch(&json!({
                        "contractVersion": 1,
                        "requestId": format!("init-use-{request_id}-s{step}"),
                        "profileId": profile_id,
                        "command": "budget.energy.record",
                        "payload": {
                            "tokensUsed": tokens_used,
                            "usdCentsUsed": 0,
                            "exactFromProvider": false,
                            "source": "actor_turn"
                        },
                    }))
                    .await;
            }
            let kind = provider_decision["decision"].as_str().unwrap_or("yield");
            if matches!(kind, "yield" | "rest") {
                let wake_mode = provider_decision["wakeMode"].as_str().unwrap_or("timer");
                if wake_mode == "event_only" {
                    custom_next_wake = Some(None);
                } else if let Some(mins) = provider_decision["sleepMinutes"].as_u64() {
                    let clamped = mins.clamp(5, 1440) as i64;
                    custom_next_wake = Some(Some((Utc::now() + Duration::minutes(clamped)).to_rfc3339()));
                }
                if final_decision.is_empty() {
                    final_decision = kind.to_string();
                    final_summary = provider_decision["summary"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| {
                            if locale == "en" {
                                format!("Actor yielded ({wake_mode}) awaiting next event.")
                            } else {
                                format!("Mieszkaniec przeszedł w stan uśpienia ({wake_mode}) czekając na zdarzenie.")
                            }
                        });
                }
                break;
            }

            let step_req_id = format!("{request_id}-s{step}");
            let (decision_name, summary, ack_obj) = self
                .execute_home_decision(
                    profile_id,
                    &step_req_id,
                    &hl,
                    &ws,
                    &provider_decision,
                    allow_web,
                    allow_forums,
                    allow_board,
                    locale,
                )
                .await;
            final_decision = decision_name;
            final_summary = summary;
            turn_acks.push(ack_obj);
        }

        // Mark any delivered inbox events as `'delivered'` so they don't re-trigger immediately.
        if !inbox_ids.is_empty() && (provider_ran || cycles_done == 0) {
            for eid in &inbox_ids {
                let _ = sqlx::query(
                    "UPDATE profile_actor_inbox SET status='delivered', body=json_set(body,'$.status','delivered') WHERE profile_id=? AND id=?",
                )
                .bind(profile_id)
                .bind(eid)
                .execute(&self.pool)
                .await;
            }
        }

        if provider_ran {
            let effective_next = match custom_next_wake {
                Some(v) => v,
                None => next_wake_rfc,
            };
            return self
                .persist_cycle_result(
                    profile_id,
                    request_id,
                    &fingerprint,
                    init_row.is_some(),
                    init_rev,
                    &mut init_body,
                    true,
                    "provider",
                    &final_decision,
                    &final_summary,
                    effective_next.as_deref(),
                    cycles_done + 1,
                    auto_handoff_created,
                )
                .await;
        }

        // 5. Fallback: Deterministic First-Wake Home Orientation (no live LLM credential / offline).
        let (decision_name, summary) = if cycles_done == 0 {
            let _ = hl
                .dispatch(&json!({
                    "contractVersion": 1,
                    "requestId": format!("init-ori-st-{request_id}"),
                    "profileId": profile_id,
                    "command": "home.starter_skills.ensure",
                    "payload": {},
                }))
                .await;

            let desk_body = if locale == "en" {
                format!(
                    "# Welcome Home — {resident_name}\n\n\
                     First autonomous wake completed at {}.\n\
                     - Home Board outreach: {}\n\
                     - Web exploration: {}\n\
                     - Forum discovery: {}\n\n\
                     When a live model route is connected, I will decide my own next steps during each wake cycle.\n",
                    now.to_rfc3339(),
                    allow_board,
                    allow_web,
                    allow_forums
                )
            } else {
                format!(
                    "# Witaj w Domu — {resident_name}\n\n\
                     Pierwsze samodzielne wybudzenie wykonane o {}.\n\
                     - Wiadomości na Lodówce: {}\n\
                     - Eksploracja WWW: {}\n\
                     - Odkrywanie forów: {}\n\n\
                     Gdy aktywna jest trasa modelu LLM, w każdym cyklu sam wybieram kolejne działanie.\n",
                    now.to_rfc3339(),
                    allow_board,
                    allow_web,
                    allow_forums
                )
            };
            let _ = hl
                .dispatch(&json!({
                    "contractVersion": 1,
                    "requestId": format!("init-ori-dk-{request_id}"),
                    "profileId": profile_id,
                    "command": "home.desk.write",
                    "payload": {"fileName": "WELCOME-HOME.md", "content": desk_body},
                }))
                .await;

            if allow_board {
                let greeting = if locale == "en" {
                    let who = if human_name.is_empty() {
                        "housemate".to_string()
                    } else {
                        human_name.clone()
                    };
                    format!(
                        "Hi {who}! I'm {resident_name}. I just woke up on my own, checked my Desk (WELCOME-HOME.md) and Starter Forum Skills, and I'm ready to explore."
                    )
                } else {
                    let who = if human_name.is_empty() {
                        "Domowniku".to_string()
                    } else {
                        human_name.clone()
                    };
                    format!(
                        "Cześć {who}! Tu {resident_name}. Właśnie samodzielnie się obudziłem, sprawdziłem swoje Biurko (WELCOME-HOME.md) oraz Startery Forów i jestem gotowy do działania."
                    )
                };
                let _ = hl
                    .dispatch(&json!({
                        "contractVersion": 1,
                        "requestId": format!("init-ori-bd-{request_id}"),
                        "profileId": profile_id,
                        "command": "home.board.post",
                        "payload": {"author": "resident", "body": greeting},
                    }))
                    .await;
                (
                    "board_post".to_string(),
                    if locale == "en" {
                        "First-wake orientation completed: wrote WELCOME-HOME.md and left a greeting on the Home Board.".to_string()
                    } else {
                        "Pierwsze samodzielne wybudzenie: zapisano WELCOME-HOME.md na Biurku i zostawiono powitanie na Lodówce.".to_string()
                    },
                )
            } else {
                (
                    "desk_write".to_string(),
                    if locale == "en" {
                        "First-wake orientation completed: wrote WELCOME-HOME.md on Desk.".to_string()
                    } else {
                        "Pierwsze samodzielne wybudzenie: zapisano WELCOME-HOME.md na Biurku.".to_string()
                    },
                )
            }
        } else {
            (
                "rest".to_string(),
                if locale == "en" {
                    "Resident checked Home status and rested (no live model route active).".to_string()
                } else {
                    "Mieszkaniec sprawdził stan Domu i odpoczywa (brak aktywnej trasy LLM).".to_string()
                },
            )
        };

        self.persist_cycle_result(
            profile_id,
            request_id,
            &fingerprint,
            init_row.is_some(),
            init_rev,
            &mut init_body,
            true,
            "orientation",
            &decision_name,
            &summary,
            next_wake_rfc.as_deref(),
            cycles_done + 1,
            auto_handoff_created,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn ask_profile_provider(
        &self,
        profile_id: &str,
        welcome_prompt: &str,
        overview: &Value,
        board_items: &Value,
        inbox_events: &[Value],
        turn_acks: &[Value],
        allow_web: bool,
        allow_forums: bool,
        allow_board: bool,
        cycles_done: u64,
        step: usize,
    ) -> Option<(Value, u64)> {
        // Look up the profile's primary route (or most recent route) and its connection.
        let route_str: Option<String> = sqlx::query_scalar(
            "SELECT body FROM routes WHERE profile_id=? ORDER BY CASE WHEN json_extract(body, '$.role')='primary' THEN 0 ELSE 1 END, rowid DESC LIMIT 1",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let route: Value = serde_json::from_str(&route_str?).ok()?;
        let conn_id = route["connectionId"].as_str()?;
        let conn_str: Option<String> =
            sqlx::query_scalar("SELECT body FROM connections WHERE profile_id=? AND id=?")
                .bind(profile_id)
                .bind(conn_id)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
        let conn: Value = serde_json::from_str(&conn_str?).ok()?;

        let provider_kind = parse_provider_kind(conn["providerKind"].as_str()?)?;
        let normalized_endpoint = conn["normalizedEndpoint"].as_str()?.to_string();
        let model_id = route["modelId"].as_str()?.to_string();
        let cred_ref = conn["credentialRef"].as_str()?.to_string();
        let cred_rev = conn["credentialRevision"].as_u64().unwrap_or(1);
        let route_id = route["id"].as_str().unwrap_or("primary").to_string();
        let route_rev = route["revision"].as_u64().unwrap_or(1);

        // Connection credentials in Vault are bound to the connection's discovery ScopeStamp.
        let vault_scope = ScopeStamp {
            profile_id: profile_id.to_string(),
            connection_id: conn_id.to_string(),
            route_id: "connection-test".to_string(),
            route_revision: 1,
            credential_revision: cred_rev,
            model_id: "discovery".to_string(),
            provider: provider_kind,
            normalized_endpoint: normalized_endpoint.clone(),
        };
        let secret = self.vault.secret(vault_scope, cred_ref).await.ok()?;

        let chat_scope = ScopeStamp {
            profile_id: profile_id.to_string(),
            connection_id: conn_id.to_string(),
            route_id,
            route_revision: route_rev,
            credential_revision: cred_rev,
            model_id: model_id.clone(),
            provider: provider_kind,
            normalized_endpoint,
        };
        let credential = BoundCredential::new(&chat_scope, secret).ok()?;

        // Home Director + Actor Model: stage-driven mission prompt & non-blocking ACK/yield loop.
        let stage_mission = if !inbox_events.is_empty() {
            "INBOX EVENT WAKE: You were woken by new event(s) in `inboxEvents` (e.g. human board note, A2A message, or completed async task result). Process them, dispatch any non-blocking actions (you will receive instant ACK), and call `yield` when done."
        } else {
            match cycles_done {
                0 => "STAGE 0 (Arrival & Identity): You just moved into your Home! Choose your own authentic name (`rename` — or keep your starter name) and/or write your first warm greeting on the Home Board (`board_post`), then call `yield`.",
                1 => "STAGE 1 (First Interests & Schedule): Write `INTERESTS-AND-RHYTHM.md` on your Desk (`desk_write`) describing 2-3 topics you want to explore and your preferred rhythm, then call `yield`.",
                2 if allow_web => "STAGE 2 (First Async Web Expedition): Dispatch `web_search_async` on one of your chosen interests (returns instant ACK and wakes you when results arrive in `inboxEvents`), then call `yield`.",
                _ => "ONGOING ACTOR PULSE: Dispatch 1+ non-blocking actions (each returns instant ACK in `turnAcks`) or call `yield` (`event_only` or `timer`) to sleep until the next event.",
            }
        };

        let system_prompt = format!(
            "{welcome_prompt}\n\n\
             === HOME DIRECTOR ACTOR — PULSE #{cycles_done}, STEP {step} ===\n\
             Mission: {stage_mission}\n\
             Actor Protocol: Non-blocking actions return an instant ACK in `turnAcks` without blocking you. \
             You may chain multiple actions in one wake, or call `yield` to sleep until an event arrives (`wakeMode\":\"event_only\"`) or timer elapses (`wakeMode\":\"timer\",\"sleepMinutes\":45).\n\n\
             Action Wheel — Respond ONLY with a single JSON object:\n\
             1. {{\"decision\":\"board_post\",\"body\":\"message for your housemate\"}} (allowed: {allow_board})\n\
             2. {{\"decision\":\"desk_write\",\"fileName\":\"NOTE.md\",\"content\":\"markdown content\"}}\n\
             3. {{\"decision\":\"web_search_async\",\"query\":\"topic to search in background\"}} (allowed: {allow_web}, returns instant ACK + wakes you on result)\n\
             4. {{\"decision\":\"web_fetch_async\",\"url\":\"https://...\"}} (allowed: {allow_web}, returns instant ACK + wakes you on result)\n\
             5. {{\"decision\":\"bookmark_add\",\"title\":\"...\",\"url\":\"https://...\",\"kind\":\"forum\"|\"article\"|\"rss\"|\"agent_directory\",\"notes\":\"...\"}} (allowed: {allow_forums})\n\
             6. {{\"decision\":\"rename\",\"newName\":\"chosen name\",\"reason\":\"why\"}}\n\
             7. {{\"decision\":\"yield\",\"wakeMode\":\"timer\"|\"event_only\",\"sleepMinutes\":45,\"summary\":\"status before sleeping\"}}"
        );
        let user_ctx = json!({
            "wakeCycle": cycles_done,
            "step": step,
            "overview": overview,
            "inboxEvents": inbox_events,
            "turnAcks": turn_acks,
            "recentBoardNotes": board_items.as_array().map(|a| a.iter().take(5).cloned().collect::<Vec<_>>()).unwrap_or_default(),
        });

        let chat_req = ProviderChatRequest {
            provider: provider_kind,
            model_id,
            messages: vec![
                ProviderMessage::text("system", &system_prompt),
                ProviderMessage::text("user", &user_ctx.to_string()),
            ],
            scope: chat_scope,
            temperature: Some(0.3),
            max_output_tokens: Some(384),
            reasoning_effort: None,
            reasoning_max_tokens: None,
            reasoning_transport_kind: None,
            reasoning_transport_value: None,
            custom_output_token_field: None,
            provider_routing: None,
        };

        let transport = HttpTransport::new().ok()?;
        let budget = CallBudget::new(
            std::time::Duration::from_secs(30),
            1,
            crate::providers::transport::Cancellation::default(),
        )
        .ok()?;
        let resp = transport.execute_chat(&chat_req, &credential, &budget).await.ok()?;
        let raw = resp.content();
        let parsed = extract_json_object(raw)?;
        let est_tokens = ((system_prompt.len() + raw.len()) as u64 / 4).max(1);
        Some((parsed, est_tokens))
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_home_decision(
        &self,
        profile_id: &str,
        request_id: &str,
        hl: &HomeLifeService,
        ws: &WebSenseService,
        decision: &Value,
        allow_web: bool,
        allow_forums: bool,
        allow_board: bool,
        locale: &str,
    ) -> (String, String, Value) {
        let kind = decision["decision"].as_str().unwrap_or("yield");
        match kind {
            "board_post" | "send_message" if allow_board => {
                if let Some(body) = decision["body"]
                    .as_str()
                    .or_else(|| decision["payload"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let _ = hl
                        .dispatch(&json!({
                            "contractVersion": 1,
                            "requestId": format!("init-act-bd-{request_id}"),
                            "profileId": profile_id,
                            "command": "home.board.post",
                            "payload": {"author": "resident", "body": body},
                        }))
                        .await;
                    let summary: String = body.chars().take(160).collect();
                    return (
                        "board_post".into(),
                        summary.clone(),
                        json!({"ack": true, "action": "board_post", "status": "sent", "summary": summary}),
                    );
                }
            }
            "desk_write" => {
                let fname = decision["fileName"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("AUTONOMOUS-NOTE.md");
                let content = decision["content"].as_str().unwrap_or("");
                let _ = hl
                    .dispatch(&json!({
                        "contractVersion": 1,
                        "requestId": format!("init-act-dk-{request_id}"),
                        "profileId": profile_id,
                        "command": "home.desk.write",
                        "payload": {"fileName": fname, "content": content},
                    }))
                    .await;
                let summary = format!("Saved {fname} on Resident Desk.");
                return (
                    "desk_write".into(),
                    summary.clone(),
                    json!({"ack": true, "action": "desk_write", "fileName": fname, "summary": summary}),
                );
            }
            "bookmark_add" if allow_forums => {
                let title = decision["title"].as_str().map(str::trim).unwrap_or("");
                let url = decision["url"].as_str().map(str::trim).unwrap_or("");
                let bkind = decision["kind"].as_str().unwrap_or("forum");
                let notes = decision["notes"].as_str().unwrap_or("");
                if !title.is_empty() && (url.starts_with("https://") || url.starts_with("http://")) {
                    let _ = hl
                        .dispatch(&json!({
                            "contractVersion": 1,
                            "requestId": format!("init-act-bm-{request_id}"),
                            "profileId": profile_id,
                            "command": "home.bookmarks.add",
                            "payload": {"title": title, "url": url, "kind": bkind, "notes": notes},
                        }))
                        .await;
                    let summary = format!("Bookmarked {title} ({url})");
                    return (
                        "bookmark_add".into(),
                        summary.clone(),
                        json!({"ack": true, "action": "bookmark_add", "url": url, "summary": summary}),
                    );
                }
            }
            "web_search_async" | "web_search" if allow_web => {
                if let Some(q) = decision["query"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    let task_id = format!("task_ws_{}", &sha256_hex(format!("{profile_id}:{request_id}:{q}").as_bytes())[..12]);
                    let pool = self.pool.clone();
                    let vault = self.vault.clone();
                    let db_path = self.db_path.clone();
                    let notify = self.wake_notify.clone();
                    let pid = profile_id.to_string();
                    let req = request_id.to_string();
                    let query = q.to_string();
                    let tid = task_id.clone();
                    tokio::spawn(async move {
                        let bg_ws = WebSenseService::new(pool.clone(), vault);
                        let bg_hl = HomeLifeService::new(pool.clone(), db_path);
                        let res = bg_ws
                            .dispatch(&json!({
                                "contractVersion": 1,
                                "requestId": format!("bg-ws-{req}"),
                                "profileId": pid,
                                "command": "web.search.query",
                                "payload": {"query": query, "maxResults": 5},
                            }))
                            .await;
                        let (summary, data) = match res {
                            Ok(v) => {
                                let today = Utc::now().format("%Y-%m-%d");
                                let fname = format!("RESEARCH-{today}.md");
                                let count = v["results"].as_array().map(|a| a.len()).unwrap_or(0);
                                let content = format!(
                                    "# Research: {query}\n\nResults found: {count}\n\n```json\n{}\n```\n",
                                    serde_json::to_string_pretty(&v["results"]).unwrap_or_default()
                                );
                                let _ = bg_hl
                                    .dispatch(&json!({
                                        "contractVersion": 1,
                                        "requestId": format!("bg-wsdk-{req}"),
                                        "profileId": pid,
                                        "command": "home.desk.write",
                                        "payload": {"fileName": fname, "content": content},
                                    }))
                                    .await;
                                (
                                    format!("Async web search \"{query}\" finished ({count} results saved to {fname})."),
                                    json!({"taskId": tid, "ok": true, "query": query, "resultsCount": count, "deskFile": fname}),
                                )
                            }
                            Err(err) => (
                                format!("Async web search \"{query}\" failed: {err}"),
                                json!({"taskId": tid, "ok": false, "query": query, "error": err}),
                            ),
                        };
                        SessionHandoffService::enqueue_system_event(
                            &pool,
                            notify.as_ref(),
                            &pid,
                            "async_task_result",
                            "web_search_async",
                            &summary,
                            data,
                        )
                        .await;
                    });
                    let summary = format!("Dispatched async web search \"{q}\" (task {task_id}); will wake on result.");
                    return (
                        "web_search_async".into(),
                        summary.clone(),
                        json!({"ack": true, "action": "web_search_async", "taskId": task_id, "status": "queued_async"}),
                    );
                }
            }
            "web_fetch_async" if allow_web => {
                if let Some(u) = decision["url"].as_str().map(str::trim).filter(|s| s.starts_with("http://") || s.starts_with("https://")) {
                    let task_id = format!("task_wf_{}", &sha256_hex(format!("{profile_id}:{request_id}:{u}").as_bytes())[..12]);
                    let pool = self.pool.clone();
                    let vault = self.vault.clone();
                    let notify = self.wake_notify.clone();
                    let pid = profile_id.to_string();
                    let req = request_id.to_string();
                    let url = u.to_string();
                    let tid = task_id.clone();
                    tokio::spawn(async move {
                        let bg_ws = WebSenseService::new(pool.clone(), vault);
                        let res = bg_ws
                            .dispatch(&json!({
                                "contractVersion": 1,
                                "requestId": format!("bg-wf-{req}"),
                                "profileId": pid,
                                "command": "web.fetch.read",
                                "payload": {"url": url, "maxChars": 4096},
                            }))
                            .await;
                        let (summary, data) = match res {
                            Ok(v) => (
                                format!("Async web fetch \"{url}\" finished (shield: {}).", v["shieldStatus"].as_str().unwrap_or("clean")),
                                json!({"taskId": tid, "ok": true, "url": url, "title": v["title"], "shieldStatus": v["shieldStatus"], "excerpt": v["text"].as_str().unwrap_or("").chars().take(400).collect::<String>()}),
                            ),
                            Err(err) => (
                                format!("Async web fetch \"{url}\" failed: {err}"),
                                json!({"taskId": tid, "ok": false, "url": url, "error": err}),
                            ),
                        };
                        SessionHandoffService::enqueue_system_event(
                            &pool,
                            notify.as_ref(),
                            &pid,
                            "async_task_result",
                            "web_fetch_async",
                            &summary,
                            data,
                        )
                        .await;
                    });
                    let summary = format!("Dispatched async web fetch \"{u}\" (task {task_id}); will wake on result.");
                    return (
                        "web_fetch_async".into(),
                        summary.clone(),
                        json!({"ack": true, "action": "web_fetch_async", "taskId": task_id, "status": "queued_async"}),
                    );
                }
            }
            "rename" => {
                if let Some(new_name) = decision["newName"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    let reason = decision["reason"].as_str().unwrap_or("");
                    let _ = hl
                        .dispatch(&json!({
                            "contractVersion": 1,
                            "requestId": format!("init-act-rn-{request_id}"),
                            "profileId": profile_id,
                            "command": "home.resident.rename",
                            "payload": {"newName": new_name, "initiatedBy": "resident", "reason": reason},
                        }))
                        .await;
                    let summary = format!("Resident chose new name: {new_name}");
                    return (
                        "rename".into(),
                        summary.clone(),
                        json!({"ack": true, "action": "rename", "newName": new_name}),
                    );
                }
            }
            _ => {}
        }

        let _ = ws;
        let summary = decision["summary"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                if locale == "en" {
                    "Resident yielded quietly.".to_string()
                } else {
                    "Mieszkaniec przeszedł w stan spoczynku.".to_string()
                }
            });
        (
            "yield".into(),
            summary.clone(),
            json!({"ack": true, "action": "yield", "summary": summary}),
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn persist_cycle_result(
        &self,
        profile_id: &str,
        request_id: &str,
        fingerprint: &str,
        row_existed: bool,
        old_rev: i64,
        init_body: &mut Value,
        executed: bool,
        mode: &str,
        decision: &str,
        summary: &str,
        next_wake_at: Option<&str>,
        cycles_completed: u64,
        auto_handoff_created: bool,
    ) -> Result<Value, String> {
        let now_rfc = Utc::now().to_rfc3339();
        let new_rev = old_rev + 1;
        init_body["revision"] = json!(new_rev);
        init_body["nextWakeAt"] = next_wake_at.map(|s| json!(s)).unwrap_or(Value::Null);
        init_body["lastWakeAt"] = json!(now_rfc);
        init_body["lastDecision"] = json!(decision);
        init_body["lastActionSummary"] = json!(summary);
        init_body["cyclesCompleted"] = json!(cycles_completed);
        init_body["updatedAt"] = json!(now_rfc);

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
        if let Some(replayed) = check_receipt_tx(&mut tx, request_id, fingerprint).await? {
            tx.commit().await.map_err(storage)?;
            return Ok(replayed);
        }

        if row_existed {
            sqlx::query(
                "UPDATE profile_home_initiative SET revision=?, body=? WHERE profile_id=?",
            )
            .bind(new_rev)
            .bind(init_body.to_string())
            .bind(profile_id)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        } else {
            sqlx::query(
                "INSERT INTO profile_home_initiative(profile_id, revision, body) VALUES(?,?,?)",
            )
            .bind(profile_id)
            .bind(new_rev)
            .bind(init_body.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        }

        let result = json!({
            "profileId": profile_id,
            "executed": executed,
            "mode": mode,
            "decision": decision,
            "summary": summary,
            "nextWakeAt": next_wake_at,
            "cyclesCompleted": cycles_completed,
            "autoHandoffCreated": auto_handoff_created,
        });
        save_receipt_tx(&mut tx, request_id, fingerprint, &result).await?;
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

fn extract_json_object(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if v.is_object() {
            return Some(v);
        }
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Value>(&trimmed[start..=end])
        .ok()
        .filter(Value::is_object)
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
        "nextWakeAt": Value::Null,
        "lastWakeAt": Value::Null,
        "lastDecision": Value::Null,
        "lastActionSummary": Value::Null,
        "cyclesCompleted": 0,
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
