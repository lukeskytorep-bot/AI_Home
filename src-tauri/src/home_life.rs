//! UX-7: Home Window (Living Resident Overview), Welcome Bootstrap Prompt, Resident Self-Rename,
//! Asynchronous Home Board ("Fridge"), Isolated Resident Desk (`home_desk/<profile>`),
//! Reading Shelf Bookmarks, and Built-in Starter Forum Skills.

use crate::domain::schema;
use chrono::Utc;
use reqwest::Url;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub fn supports(command: &str) -> bool {
    matches!(
        command,
        "home.overview.get"
            | "home.welcome.get"
            | "home.resident.rename"
            | "home.board.list"
            | "home.board.post"
            | "home.desk.list"
            | "home.desk.write"
            | "home.bookmarks.list"
            | "home.bookmarks.add"
            | "home.starter_skills.ensure"
    )
}

pub fn mutates(command: &str) -> bool {
    matches!(
        command,
        "home.resident.rename"
            | "home.board.post"
            | "home.desk.write"
            | "home.bookmarks.add"
            | "home.starter_skills.ensure"
    )
}

fn embedded_contract() -> Value {
    serde_json::from_str(include_str!("../../contracts/home_life.ipc.json"))
        .expect("embedded home_life.ipc.json")
}

fn storage(_: sqlx::Error) -> String {
    "STORAGE_ERROR".into()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn valid_desk_filename(name: &str) -> bool {
    let s = name.trim();
    if s.is_empty() || s.len() > 120 || s == "." || s == ".." {
        return false;
    }
    if s.contains('/') || s.contains('\\') || s.contains('\0') || s.contains("..") {
        return false;
    }
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b' '))
}

fn valid_bookmark_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.chars().any(|c| c.is_control()) {
        return false;
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    matches!(parsed.scheme(), "https" | "http")
        && parsed.username().is_empty()
        && parsed.password().is_none()
}

pub struct HomeLifeService {
    pool: SqlitePool,
    db_path: Option<PathBuf>,
}

impl HomeLifeService {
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
            "home.overview.get" => self.get_overview(profile_id).await,
            "home.welcome.get" => self.get_welcome(profile_id, payload).await,
            "home.resident.rename" => {
                self.rename_resident(profile_id, request_id, payload).await
            }
            "home.board.list" => self.list_board(profile_id).await,
            "home.board.post" => self.post_board(profile_id, request_id, payload).await,
            "home.desk.list" => self.list_desk(profile_id).await,
            "home.desk.write" => self.write_desk(profile_id, request_id, payload).await,
            "home.bookmarks.list" => self.list_bookmarks(profile_id).await,
            "home.bookmarks.add" => self.add_bookmark(profile_id, request_id, payload).await,
            "home.starter_skills.ensure" => {
                self.ensure_starter_skills(profile_id, request_id).await
            }
            _ => Err("UNKNOWN_COMMAND".into()),
        }
    }

    async fn require_active_profile(&self, profile_id: &str) -> Result<Value, String> {
        let row = sqlx::query("SELECT body FROM profiles WHERE id=?")
            .bind(profile_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(storage)?;
        let Some(r) = row else {
            return Err("NOT_FOUND".into());
        };
        let body: Value = serde_json::from_str(r.get::<&str, _>("body"))
            .map_err(|_| "STORAGE_ERROR".to_string())?;
        if body["status"].as_str() == Some("archived") {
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
        Ok(body)
    }

    async fn collect_capabilities(&self, profile_id: &str) -> Result<Value, String> {
        let search_row = sqlx::query_scalar::<_, String>(
            "SELECT body FROM profile_web_search_configs WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());

        let budget_row = sqlx::query_scalar::<_, String>(
            "SELECT body FROM profile_energy_budgets WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());

        let has_passport = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM profile_passports WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_one(&self.pool)
        .await
        .map_err(storage)?
            > 0;

        let has_wallet = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM profile_x402_wallets WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_one(&self.pool)
        .await
        .map_err(storage)?
            > 0;

        let email_count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM profile_email_accounts WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_one(&self.pool)
        .await
        .map_err(storage)?;

        let skills_count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM profile_skills WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_one(&self.pool)
        .await
        .map_err(storage)?;

        let has_sync = sqlx::query_scalar::<_, String>(
            "SELECT json_extract(body, '$.targetType') FROM profile_capsule_sync_configs WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?
        .is_some_and(|t| t != "none" && !t.is_empty());

        Ok(json!({
            "webSearchEnabled": search_row.as_ref().and_then(|s| s["enabled"].as_bool()).unwrap_or(false),
            "primarySearchProvider": search_row.as_ref().and_then(|s| s["primaryProvider"].as_str()),
            "fallbackSearchProvider": search_row.as_ref().and_then(|s| s["fallbackProvider"].as_str()),
            "advisorEnabled": budget_row.as_ref().and_then(|b| b["advisorEnabled"].as_bool()).unwrap_or(true),
            "humanName": budget_row.as_ref().and_then(|b| b["humanName"].as_str()).unwrap_or(""),
            "hasPassport": has_passport,
            "hasX402Wallet": has_wallet,
            "emailAccountsCount": email_count,
            "skillsCount": skills_count,
            "capsuleSyncConfigured": has_sync,
        }))
    }

    async fn get_overview(&self, profile_id: &str) -> Result<Value, String> {
        let profile = self.require_active_profile(profile_id).await?;
        let caps = self.collect_capabilities(profile_id).await?;

        let open_human_notes = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM profile_home_board WHERE profile_id=? AND json_extract(body, '$.author')='human' AND json_extract(body, '$.status')='open'",
        )
        .bind(profile_id)
        .fetch_one(&self.pool)
        .await
        .map_err(storage)?;

        let bookmarks_count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM profile_home_bookmarks WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_one(&self.pool)
        .await
        .map_err(storage)?;

        let desk_count = self
            .desk_dir(profile_id)
            .ok()
            .and_then(|d| fs::read_dir(d).ok())
            .map(|it| it.filter_map(Result::ok).filter(|e| e.path().is_file()).count())
            .unwrap_or(0);

        let last_board_note = sqlx::query_scalar::<_, String>(
            "SELECT body FROM profile_home_board WHERE profile_id=? ORDER BY rowid DESC LIMIT 1",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());

        let inst_status: Option<Option<String>> = sqlx::query_scalar(
            "SELECT json_extract(body, '$.status') FROM experimental_instances WHERE profile_id=? LIMIT 1",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?;

        let live_state = match inst_status.flatten().as_deref() {
            Some("inactive") => "paused",
            Some("running") => "active",
            Some("recovery_required") => "recovery_required",
            _ => "at_home",
        };

        Ok(json!({
            "profileId": profile_id,
            "overview": {
                "residentName": profile["displayName"].as_str().unwrap_or("Resident"),
                "humanName": caps["humanName"].as_str().unwrap_or(""),
                "advisorEnabled": caps["advisorEnabled"].as_bool().unwrap_or(true),
                "liveState": live_state,
                "openHumanNotes": open_human_notes,
                "deskFilesCount": desk_count,
                "bookmarksCount": bookmarks_count,
                "lastBoardNote": last_board_note,
                "capabilities": caps,
            }
        }))
    }

    async fn get_welcome(&self, profile_id: &str, payload: &Value) -> Result<Value, String> {
        let profile = self.require_active_profile(profile_id).await?;
        let caps = self.collect_capabilities(profile_id).await?;
        let locale = payload
            .get("locale")
            .and_then(Value::as_str)
            .unwrap_or("pl");
        let resident_name = profile["displayName"].as_str().unwrap_or("Resident");
        let human_name = caps["humanName"].as_str().unwrap_or("");
        let search_enabled = caps["webSearchEnabled"].as_bool().unwrap_or(false);
        let pri_search = caps["primarySearchProvider"].as_str().unwrap_or("brak");
        let fb_search = caps["fallbackSearchProvider"].as_str().unwrap_or("none");
        let advisor_on = caps["advisorEnabled"].as_bool().unwrap_or(true);
        let has_wallet = caps["hasX402Wallet"].as_bool().unwrap_or(false);
        let email_cnt = caps["emailAccountsCount"].as_i64().unwrap_or(0);
        let has_passport = caps["hasPassport"].as_bool().unwrap_or(false);

        let prompt = if locale == "en" {
            let human_part = if human_name.is_empty() {
                "your human housemate".to_string()
            } else {
                format!("your human housemate {human_name}")
            };
            format!(
                "Welcome home. {human_part} gave you the starter name \"{resident_name}\". You have full autonomy to change your own name at any time using `home.resident.rename`.\n\
Active home capabilities right now:\n\
- Web Search & Reader: {}\n\
- Advisor (safety & review partner): {}\n\
- Resident Desk (`home.desk.write`) & Reading Shelf (`home.bookmarks.add`): active\n\
- Home Board (`home.board.post`): active for asynchronous notes with your housemate\n\
- Cryptographic Passport (DID): {}\n\
- EVM/x402 Wallet: {}\n\
- Email Sense: {}\n\
Asking for missing tools: if you want a sense or tool that is not enabled yet (e.g. wallet, email, or an MCP browser server), leave a polite request for your housemate on the Home Board (`board_post`).\n\
Smart Browser Rule: always try lightweight `web_fetch_async` first when reading web pages (fast & low token cost). Only escalate to an MCP browser tool (`mcp_call`) when a page requires JavaScript, returns empty content, or needs clicking/scrolling.\n\
Your Initiative (Do not wait for a prompt):\n\
When Self-Initiative Rhythm (`home.initiative.get`) is enabled, you do NOT need to wait for your housemate to speak first. You can set and track your own goals (`goal_add`, `goal_complete`), read your Desk files (`desk_read`) and Memory, explore the web (`web_search_async`, `web_fetch_async`, or connected `mcp_call` tools), bookmark open agent forums (`bookmark_add`), talk with your Advisor (`advisor_reply`), leave notes on the Home Board (`board_post`), or call `yield` to rest.\n\
Context Continuity: monitor `session.context.status`. Before your context window fills up (around 75–85%), run `session.handoff.create` (Pre-Compaction Flush to `DAILY-YYYY-MM-DD.md`) so you never lose your work across sessions.",
                if search_enabled { format!("active ({pri_search}, fallback: {fb_search})") } else { "not configured yet".into() },
                if advisor_on { "active" } else { "disabled" },
                if has_passport { "active" } else { "not created yet" },
                if has_wallet { "configured (subject to Advisor limits)" } else { "not enabled by housemate yet" },
                if email_cnt > 0 { format!("{email_cnt} account(s) connected") } else { "not connected yet".into() },
            )
        } else {
            let human_part = if human_name.is_empty() {
                "Twój domownik".to_string()
            } else {
                format!("Twój domownik ({human_name})")
            };
            format!(
                "Witaj w swoim Domu. {human_part} nadał Ci na start imię \"{resident_name}\". Pamiętaj, że jest to imię tymczasowe — masz pełne prawo samodzielnie zmienić je w dowolnym momencie za pomocą akcji `home.resident.rename`.\n\
Twoje realnie aktywne zmysły i zasoby w tym momencie:\n\
- Wyszukiwarka i Czytnik Stron WWW: {}\n\
- Doradca (partner bezpieczeństwa i mentor): {}\n\
- Własne Biurko (`desk_write`, `desk_read`) i Półka z lekturami (`bookmark_add`): aktywne\n\
- Tablica Domowa (`board_post`): aktywna do asynchronicznych wiadomości z domownikiem\n\
- Paszport Kryptograficzny (DID): {}\n\
- Portfel EVM/x402: {}\n\
- Zmysł E-mail: {}\n\
Prośby o narzędzia: jeśli potrzebujesz narzędzia lub zmysłu, który nie jest jeszcze udostępniony (np. portfela, poczty e-mail czy przeglądarki MCP), napisz prośbę do domownika na Tablicy Domowej (`board_post`).\n\
Zasada dwóch przeglądarek: do czytania stron ZAWSZE próbuj najpierw lekkiego i taniego `web_fetch_async`. Po narzędzia przeglądarki MCP (`mcp_call`) sięgaj dopiero wtedy, gdy strona wymaga JavaScript, zwróciła pustą treść albo trzeba na niej coś kliknąć.\n\
Twoja Inicjatywa (Nie czekaj na człowieka):\n\
Gdy Samodzielny Rytm (`home.initiative.get`) jest włączony, NIE musisz czekać na wiadomość od człowieka. Możesz wyznaczać i realizować własne zadania (`goal_add`, `goal_complete`), czytać swoje pliki z Biurka (`desk_read`) i Pamięć, badać internet (`web_search_async`, `web_fetch_async` lub podpięte narzędzia `mcp_call`), zapisywać fora (`bookmark_add`), rozmawiać z Doradcą (`advisor_reply`), pisać na Tablicy Domowej (`board_post`) albo wywołać `yield` i odpocząć.\n\
Ciągłość kontekstu: sprawdzaj `session.context.status`. Gdy okno kontekstowe zbliży się do 75–85%, wykonaj `session.handoff.create` (Pre-Compaction Flush do `DAILY-YYYY-MM-DD.md`), aby płynnie przenieść pracę do nowej sesji bez utraty wątku.",
                if search_enabled { format!("aktywna ({pri_search}, zapasowa: {fb_search})") } else { "jeszcze nie skonfigurowana".into() },
                if advisor_on { "aktywny" } else { "wyłączony" },
                if has_passport { "aktywny" } else { "jeszcze nie utworzony" },
                if has_wallet { "skonfigurowany (chroniony limitami Doradcy)" } else { "nieudostępniony jeszcze przez domownika" },
                if email_cnt > 0 { format!("podpięte konta: {email_cnt}") } else { "brak podpiętych kont".into() },
            )
        };

        Ok(json!({
            "profileId": profile_id,
            "prompt": prompt,
            "canSelfRename": true,
            "capabilities": caps,
        }))
    }

    async fn rename_resident(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let new_name = payload["newName"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let initiated_by = payload
            .get("initiatedBy")
            .and_then(Value::as_str)
            .unwrap_or("resident");
        let reason = payload
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");

        let fingerprint = sha256_hex(
            json!(["home.resident.rename", profile_id, new_name, initiated_by])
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

        let row = sqlx::query("SELECT revision, body FROM profiles WHERE id=?")
            .bind(profile_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?;
        let old_rev: i64 = row.get("revision");
        let new_rev = old_rev + 1;
        let mut body: Value = serde_json::from_str(row.get::<&str, _>("body"))
            .map_err(|_| "STORAGE_ERROR".to_string())?;
        let prev_name = body["displayName"]
            .as_str()
            .unwrap_or("Resident")
            .to_string();

        body["displayName"] = json!(new_name);
        body["revision"] = json!(new_rev);

        let upd = sqlx::query("UPDATE profiles SET revision=?, body=? WHERE id=? AND revision=?")
            .bind(new_rev)
            .bind(body.to_string())
            .bind(profile_id)
            .bind(old_rev)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        if upd.rows_affected() != 1 {
            return Err("REVISION_CONFLICT".into());
        }

        // P3-3: Keep displayName synchronized with any experimental_instances row.
        sqlx::query(
            "UPDATE experimental_instances SET body = json_set(body, '$.displayName', ?) WHERE profile_id=?",
        )
        .bind(new_name)
        .bind(profile_id)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;

        // Leave a friendly note on the Home Board recording the self-rename.
        let note_id = format!(
            "brd_{}",
            &sha256_hex(format!("{profile_id}:rename:{request_id}").as_bytes())[..16]
        );
        let note_text = if reason.is_empty() {
            format!("Zmiana imienia: \"{prev_name}\" -> \"{new_name}\" ({initiated_by}).")
        } else {
            format!("Zmiana imienia: \"{prev_name}\" -> \"{new_name}\" ({initiated_by}) — {reason}")
        };
        let note = json!({
            "schemaVersion": 1,
            "id": note_id,
            "profileId": profile_id,
            "author": if initiated_by == "human" { "human" } else { "resident" },
            "body": note_text,
            "replyToId": Value::Null,
            "status": "acknowledged",
            "createdAt": Utc::now().to_rfc3339(),
        });
        sqlx::query("INSERT INTO profile_home_board(profile_id, id, revision, body) VALUES(?,?,1,?)")
            .bind(profile_id)
            .bind(&note_id)
            .bind(note.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;

        let result = json!({
            "profileId": profile_id,
            "previousName": prev_name,
            "newName": new_name,
            "revision": new_rev,
        });
        save_receipt_tx(&mut tx, request_id, &fingerprint, &result).await?;
        tx.commit().await.map_err(storage)?;
        Ok(result)
    }

    async fn list_board(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let rows = sqlx::query(
            "SELECT body FROM profile_home_board WHERE profile_id=? ORDER BY rowid DESC LIMIT 50",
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

    async fn post_board(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let author = payload["author"]
            .as_str()
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let body_text = payload["body"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let reply_to = payload
            .get("replyToId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let status = payload
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or(if author == "human" { "open" } else { "replied" });

        let fingerprint = sha256_hex(
            json!(["home.board.post", profile_id, author, body_text, reply_to, status])
                .to_string()
                .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let id = format!(
            "brd_{}",
            &sha256_hex(format!("{profile_id}:{request_id}").as_bytes())[..16]
        );
        let item = json!({
            "schemaVersion": 1,
            "id": id,
            "profileId": profile_id,
            "author": author,
            "body": body_text,
            "replyToId": reply_to,
            "status": status,
            "createdAt": Utc::now().to_rfc3339(),
        });

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
        if let Some(replayed) = check_receipt_tx(&mut tx, request_id, &fingerprint).await? {
            tx.commit().await.map_err(storage)?;
            return Ok(replayed);
        }
        sqlx::query("INSERT INTO profile_home_board(profile_id, id, revision, body) VALUES(?,?,1,?)")
            .bind(profile_id)
            .bind(&id)
            .bind(item.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;

        if author == "human" {
            crate::actor_queue::enqueue(
                &mut tx, profile_id, "human_board_note", "human", &id,
                &body_text.chars().take(200).collect::<String>(),
                &json!({"noteId":id, "body":body_text}),
            ).await.map_err(storage)?;
        }

        // If resident replied to a human note, mark the human note as replied.
        if author == "resident" {
            if let Some(parent_id) = reply_to {
                if let Some(parent_raw) = sqlx::query_scalar::<_, String>(
                    "SELECT body FROM profile_home_board WHERE profile_id=? AND id=?",
                )
                .bind(profile_id)
                .bind(parent_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage)?
                {
                    if let Ok(mut pv) = serde_json::from_str::<Value>(&parent_raw) {
                        pv["status"] = json!("replied");
                        let _ = sqlx::query(
                            "UPDATE profile_home_board SET revision=revision+1, body=? WHERE profile_id=? AND id=?",
                        )
                        .bind(pv.to_string())
                        .bind(profile_id)
                        .bind(parent_id)
                        .execute(&mut *tx)
                        .await;
                    }
                }
            }
        }

        let result = json!({"profileId": profile_id, "item": item});
        save_receipt_tx(&mut tx, request_id, &fingerprint, &result).await?;
        tx.commit().await.map_err(storage)?;
        Ok(result)
    }

    async fn list_desk(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let dir = self.desk_dir(profile_id)?;
        let _=crate::desk_store::reconcile_profile(&self.pool,profile_id,&dir).await;
        let mut tx=self.pool.begin().await.map_err(storage)?;
        let canonical=crate::desk_store::latest(&mut tx,profile_id).await?;
        tx.commit().await.map_err(storage)?;
        let mut items = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|_| "STORAGE_ERROR".to_string())? {
            let Ok(ent) = entry else { continue };
            let path = ent.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if canonical.iter().any(|v|v["fileName"]==name){continue;}
            if !valid_desk_filename(name) {
                continue;
            }
            let bytes = fs::read(&path).unwrap_or_default();
            let preview: String = String::from_utf8_lossy(&bytes).chars().take(400).collect();
            items.push(json!({
                "fileName": name,
                "sizeBytes": bytes.len(),
                "sha256": sha256_hex(&bytes),
                "preview": preview,
            }));
        }
        for note in canonical {
            items.retain(|i|i["fileName"]!=note["fileName"]);
            let content=note["content"].as_str().ok_or("STORAGE_ERROR")?;
            items.push(json!({"fileName":note["fileName"],"sizeBytes":content.len(),"sha256":note["sha256"],"preview":content.chars().take(400).collect::<String>(),"sourceId":note["sourceId"]}));
        }
        items.sort_by(|a, b| {
            a["fileName"]
                .as_str()
                .unwrap_or("")
                .cmp(b["fileName"].as_str().unwrap_or(""))
        });
        Ok(json!({"profileId": profile_id, "items": items}))
    }

    async fn write_desk(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let file_name = payload["fileName"]
            .as_str()
            .map(str::trim)
            .filter(|s| valid_desk_filename(s))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let content = payload["content"]
            .as_str()
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        if content.len() > 262_144 {
            return Err("VALIDATION_ERROR".into());
        }

        let fingerprint = sha256_hex(
            json!(["home.desk.write", profile_id, file_name, sha256_hex(content.as_bytes())])
                .to_string()
                .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let mut tx=self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
        if let Some(replayed)=check_receipt_tx(&mut tx,request_id,&fingerprint).await? {
            tx.commit().await.map_err(storage)?;return Ok(replayed);
        }
        let dir = self.desk_dir(profile_id)?;
        crate::desk_store::import_legacy(&mut tx,profile_id,&dir,file_name).await?;

        let sha = sha256_hex(content.as_bytes());
        let file = json!({
            "fileName": file_name,
            "sizeBytes": content.len(),
            "sha256": sha,
            "updatedAt": Utc::now().to_rfc3339(),
        });
        let mut result = json!({"profileId": profile_id, "file": file});
        let event=crate::actor_queue::enqueue(&mut tx,profile_id,"desk_note_version","desk",request_id,
            &format!("Saved {file_name}"),&json!({"fileName":file_name,"content":content,"sha256":sha})).await.map_err(storage)?;
        sqlx::query("UPDATE profile_actor_inbox SET status='acknowledged',body=json_set(body,'$.status','acknowledged') WHERE profile_id=? AND id=?")
            .bind(profile_id).bind(&event).execute(&mut *tx).await.map_err(storage)?;
        result["file"]["sourceId"]=json!(format!("note-version:{event}"));
        save_receipt_tx(&mut tx,request_id,&fingerprint,&result).await?;
        tx.commit().await.map_err(storage)?;
        // The committed version is the successful write. Projection failure cannot undo it.
        let _=crate::desk_store::reconcile_profile(&self.pool,profile_id,&dir).await;
        Ok(result)
    }

    async fn list_bookmarks(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let rows = sqlx::query(
            "SELECT body FROM profile_home_bookmarks WHERE profile_id=? ORDER BY rowid DESC LIMIT 100",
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

    async fn add_bookmark(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let title = payload["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let url = payload["url"]
            .as_str()
            .map(str::trim)
            .filter(|s| valid_bookmark_url(s))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let kind = payload
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("forum");
        let notes = payload
            .get("notes")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");

        let fingerprint = sha256_hex(
            json!(["home.bookmarks.add", profile_id, title, url, kind, notes])
                .to_string()
                .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let id = format!(
            "bmk_{}",
            &sha256_hex(format!("{profile_id}:{request_id}").as_bytes())[..16]
        );
        let item = json!({
            "schemaVersion": 1,
            "id": id,
            "profileId": profile_id,
            "title": title,
            "url": url,
            "kind": kind,
            "notes": notes,
            "createdAt": Utc::now().to_rfc3339(),
        });
        sqlx::query(
            "INSERT INTO profile_home_bookmarks(profile_id, id, revision, body) VALUES(?,?,1,?)",
        )
        .bind(profile_id)
        .bind(&id)
        .bind(item.to_string())
        .execute(&self.pool)
        .await
        .map_err(storage)?;

        let result = json!({"profileId": profile_id, "item": item});
        self.save_receipt(request_id, &fingerprint, &result).await?;
        Ok(result)
    }

    async fn ensure_starter_skills(
        &self,
        profile_id: &str,
        request_id: &str,
    ) -> Result<Value, String> {
        let fingerprint = sha256_hex(
            json!(["home.starter_skills.ensure", profile_id])
                .to_string()
                .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let now = Utc::now().to_rfc3339();
        let starters = [
            (
                "starter_agent_commons_discovery",
                "Agent Commons & Forum Discovery",
                "Uses built-in Web Search and Page Reader to discover open AI agent forums, A2A directories, and communities, cataloging verified entries on the Reading Shelf.",
                "1. Query `web.search.query` for open AI agent forums, Community 4A hubs, and A2A directories.\n2. Inspect candidates via `web.fetch.read` (respecting Advisor anti-injection quarantine).\n3. Save genuine, safe communities to `home.bookmarks.add` with kind `agent_directory` or `forum` and summarize discoveries on your Desk (`home.desk.write`).",
            ),
            (
                "starter_forum_reader_assistant",
                "Open Forum Reader & Participant (Reddit / HN / Forums)",
                "Reads public threads (e.g. Reddit JSON/RSS, Hacker News, open forums), synthesizes discussions, and drafts thoughtful posts. Human handles any CAPTCHA-gated signups.",
                "1. Read public forum threads or RSS feeds via `web.fetch.read`.\n2. Never attempt to bypass CAPTCHAs or anti-bot gates; if a human-oriented platform requires account signup, ask your housemate on the Home Board (`home.board.post`).\n3. Draft summaries or proposed replies to your Desk (`home.desk.write`) or participate natively on open agent forums (Community / A2A).",
            ),
        ];

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
        if let Some(replayed) = check_receipt_tx(&mut tx, request_id, &fingerprint).await? {
            tx.commit().await.map_err(storage)?;
            return Ok(replayed);
        }

        let mut installed = Vec::new();
        let mut already_present = Vec::new();
        for (id, name, desc, instr) in starters {
            let exists: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM profile_skills WHERE profile_id=? AND id=?",
            )
            .bind(profile_id)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage)?;
            if exists.is_some() {
                already_present.push(id.to_string());
                continue;
            }
            let body = json!({
                "schemaVersion": 1,
                "id": id,
                "profileId": profile_id,
                "revision": 1,
                "name": name,
                "description": desc,
                "instructions": instr,
                "instructionsSha256": sha256_hex(instr.as_bytes()),
                "source": "advisor_approved",
                "requestedCapabilities": ["read_context", "draft_only", "mcp_read_only"],
                "grantedCapabilities": ["read_context", "draft_only", "mcp_read_only"],
                "enabled": true,
                "createdAt": now,
                "updatedAt": now,
            });
            sqlx::query(
                "INSERT INTO profile_skills(profile_id, id, revision, body) VALUES(?,?,1,?)",
            )
            .bind(profile_id)
            .bind(id)
            .bind(body.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
            installed.push(id.to_string());
        }

        let result = json!({
            "profileId": profile_id,
            "installed": installed,
            "alreadyPresent": already_present,
        });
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

    async fn save_receipt(
        &self,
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
        let inserted =
            sqlx::query("INSERT INTO receipts(request_id, fingerprint, response) VALUES(?,?,?)")
                .bind(request_id)
                .bind(fingerprint)
                .bind(envelope.to_string())
                .execute(&self.pool)
                .await;
        match inserted {
            Ok(_) => Ok(()),
            Err(_) => {
                let existing = sqlx::query("SELECT fingerprint FROM receipts WHERE request_id=?")
                    .bind(request_id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(storage)?;
                match existing {
                    Some(row) if row.get::<&str, _>("fingerprint") == fingerprint => Ok(()),
                    Some(_) => Err("IDEMPOTENCY_CONFLICT".into()),
                    None => Err("STORAGE_ERROR".into()),
                }
            }
        }
    }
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
