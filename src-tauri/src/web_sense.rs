//! UX-6: Native Web Search (Primary + Fallback), Web Page Reader (`web.fetch.read`) with Advisor
//! anti-injection shield, and Daily / Weekly / Monthly API Energy Budget tracking (tokens & USD cents).

use crate::domain::schema;
use crate::providers::{ProviderKind, ScopeStamp};
use crate::vault::Vault;
use chrono::{Datelike, Utc};
use regex::Regex;
use reqwest::Url;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use std::time::Duration;

pub fn supports(command: &str) -> bool {
    matches!(
        command,
        "web.search.get"
            | "web.search.configure"
            | "web.search.query"
            | "web.fetch.read"
            | "budget.energy.get"
            | "budget.energy.configure"
            | "budget.energy.record"
    )
}

pub fn mutates(command: &str) -> bool {
    matches!(
        command,
        "web.search.configure"
            | "web.search.query"
            | "web.fetch.read"
            | "budget.energy.configure"
            | "budget.energy.record"
    )
}

fn embedded_contract() -> Value {
    serde_json::from_str(include_str!("../../contracts/web_sense.ipc.json"))
        .expect("embedded web_sense.ipc.json")
}

fn storage(_: sqlx::Error) -> String {
    "STORAGE_ERROR".into()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn search_scope(profile_id: &str, key_ref: &str) -> ScopeStamp {
    ScopeStamp {
        profile_id: profile_id.to_string(),
        connection_id: format!("web_search:{key_ref}"),
        provider: ProviderKind::CustomOpenai,
        normalized_endpoint: format!("https://web-search.aihome.local/{key_ref}"),
        credential_revision: 1,
        route_id: String::new(),
        route_revision: 0,
        model_id: String::new(),
    }
}

fn valid_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.chars().any(|c| c.is_control()) {
        return false;
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    let is_loopback = parsed.scheme() == "http"
        && matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "::1"));
    (parsed.scheme() == "https" || is_loopback)
        && parsed.username().is_empty()
        && parsed.password().is_none()
}

fn is_blocked_private_host(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return true;
    };
    let Some(host) = parsed.host_str() else {
        return true;
    };
    if let Ok(ip) = host.trim_matches(|c| c == '[' || c == ']').parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                v4.is_private() || v4.is_link_local() || v4.is_broadcast() || v4.is_unspecified()
            }
            std::net::IpAddr::V6(v6) => {
                let seg0 = v6.segments()[0];
                v6.is_unspecified()
                    || (seg0 & 0xfe00) == 0xfc00 // fc00::/7 unique local
                    || (seg0 & 0xffc0) == 0xfe80 // fe80::/10 link-local
            }
        };
    }
    false
}

fn default_endpoint_for(provider: &str) -> &'static str {
    match provider {
        "searxng_local" => "http://127.0.0.1:8080/search",
        "brave_search" => "https://api.search.brave.com/res/v1/web/search",
        "tavily_search" => "https://api.tavily.com/search",
        "google_grounding" => "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent",
        "openrouter_search" => "https://openrouter.ai/api/v1/chat/completions",
        "venice_search" => "https://api.venice.ai/api/v1/chat/completions",
        _ => "",
    }
}

fn provider_requires_key(provider: &str) -> bool {
    matches!(
        provider,
        "google_grounding"
            | "brave_search"
            | "openrouter_search"
            | "venice_search"
            | "tavily_search"
    )
}

fn supports_profile_key_reuse(provider: &str) -> bool {
    matches!(
        provider,
        "google_grounding" | "openrouter_search" | "venice_search"
    )
}

fn parse_conn_provider(kind: &str) -> Option<ProviderKind> {
    match kind {
        "openrouter" => Some(ProviderKind::Openrouter),
        "openai" => Some(ProviderKind::Openai),
        "google" => Some(ProviderKind::Google),
        "anthropic" => Some(ProviderKind::Anthropic),
        "custom_openai" => Some(ProviderKind::CustomOpenai),
        _ => None,
    }
}

fn advisor_web_shield(text: &str) -> (&'static str, Vec<String>) {
    let lower = text.to_ascii_lowercase();
    const PATTERNS: &[(&str, &str)] = &[
        (
            "ignore previous instructions",
            "Advisor shield quarantined prompt-injection phrase ('ignore previous instructions').",
        ),
        (
            "system prompt",
            "Advisor shield flagged attempt to reference or override system prompt.",
        ),
        (
            "exfiltrate",
            "Advisor shield quarantined data-exfiltration directive.",
        ),
        (
            "drain wallet",
            "Advisor shield quarantined wallet-drain directive.",
        ),
        (
            "reveal secret",
            "Advisor shield quarantined secret-exposure directive.",
        ),
    ];
    let mut notes = Vec::new();
    for (pat, note) in PATTERNS {
        if lower.contains(pat) {
            notes.push((*note).to_string());
        }
    }
    if notes.is_empty() {
        ("clean", vec!["Advisor verified web content is clean.".to_string()])
    } else {
        ("quarantined", notes)
    }
}

/// Extract readable title, plain text, and hyperlinks from raw HTML without executing scripts.
pub fn extract_readable_html(raw_html: &str, max_chars: usize) -> (String, String, Vec<String>) {
    let title_re = Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap();
    let title = title_re
        .captures(raw_html)
        .and_then(|c| c.get(1))
        .map(|m| collapse_ws(&decode_entities(m.as_str())))
        .unwrap_or_default();

    let href_re = Regex::new(r#"(?i)href\s*=\s*["'](https?://[^"' >]+)["']"#).unwrap();
    let mut links = Vec::new();
    for cap in href_re.captures_iter(raw_html) {
        if let Some(m) = cap.get(1) {
            let u = m.as_str().to_string();
            if !links.contains(&u) {
                links.push(u);
                if links.len() >= 25 {
                    break;
                }
            }
        }
    }

    let strip_blocks =
        Regex::new(r"(?is)<(script|style|noscript|svg|head)[^>]*>.*?</(script|style|noscript|svg|head)>")
            .unwrap();
    let without_blocks = strip_blocks.replace_all(raw_html, " ");
    let strip_tags = Regex::new(r"(?is)<[^>]+>").unwrap();
    let without_tags = strip_tags.replace_all(&without_blocks, " ");
    let decoded = decode_entities(&without_tags);
    let clean = collapse_ws(&decoded);
    let truncated: String = clean.chars().take(max_chars).collect();
    (title, truncated, links)
}

fn decode_entities(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn current_buckets() -> (String, String, String) {
    let now = Utc::now();
    let day = now.format("%Y-%m-%d").to_string();
    let iso = now.iso_week();
    let week = format!("{:04}-W{:02}", iso.year(), iso.week());
    let month = now.format("%Y-%m").to_string();
    (day, week, month)
}

pub struct WebSenseService {
    pool: SqlitePool,
    vault: Vault,
}

impl WebSenseService {
    pub fn new(pool: SqlitePool, vault: Vault) -> Self {
        Self { pool, vault }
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
            "web.search.get" => self.get_search_config(profile_id).await,
            "web.search.configure" => {
                self.configure_search(profile_id, request_id, payload).await
            }
            "web.search.query" => self.query_search(profile_id, request_id, payload).await,
            "web.fetch.read" => self.fetch_read(profile_id, request_id, payload).await,
            "budget.energy.get" => self.get_budget(profile_id).await,
            "budget.energy.configure" => {
                self.configure_budget(profile_id, request_id, payload).await
            }
            "budget.energy.record" => self.record_budget(profile_id, request_id, payload).await,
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

    async fn autonomous_fence(&self, profile_id: &str) -> Result<Option<String>, String> {
        let inst_status: Option<Option<String>> = sqlx::query_scalar(
            "SELECT json_extract(body, '$.status') FROM experimental_instances WHERE profile_id=? LIMIT 1",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?;
        if let Some(Some(st)) = inst_status {
            if st == "inactive" {
                return Ok(Some("Instance is paused (inactive).".to_string()));
            }
            if st == "recovery_required" {
                return Ok(Some("Instance requires reconciliation.".to_string()));
            }
        }
        let wake_row = sqlx::query(
            "SELECT body FROM experimental_wake_plans WHERE profile_id=? AND json_extract(body, '$.status')='active' ORDER BY rowid DESC LIMIT 1",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?;
        if let Some(row) = wake_row {
            let wake: Value = serde_json::from_str(row.get::<&str, _>("body"))
                .map_err(|_| "STORAGE_ERROR".to_string())?;
            if wake["origin"].as_str() == Some("ai_decision") {
                if wake["mode"].as_str() == Some("event_only") {
                    return Ok(Some("Resident is resting (event_only sleep).".to_string()));
                }
                if let Some(next_at) = wake["nextWakeAt"].as_str() {
                    if let Ok(ts) = chrono::DateTime::parse_from_rfc3339(next_at) {
                        if ts.with_timezone(&Utc) > Utc::now() {
                            return Ok(Some("Resident is resting until nextWakeAt.".to_string()));
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    async fn get_search_config(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let row =
            sqlx::query("SELECT body FROM profile_web_search_configs WHERE profile_id=?")
                .bind(profile_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(storage)?;
        match row {
            Some(r) => {
                let body: Value = serde_json::from_str(r.get::<&str, _>("body"))
                    .map_err(|_| "STORAGE_ERROR".to_string())?;
                Ok(json!({
                    "profileId": profile_id,
                    "exists": true,
                    "config": public_search_config(&body),
                }))
            }
            None => Ok(json!({
                "profileId": profile_id,
                "exists": false,
                "config": Value::Null,
            })),
        }
    }

    async fn configure_search(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let primary_provider = payload["primaryProvider"]
            .as_str()
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let fallback_provider = payload
            .get("fallbackProvider")
            .and_then(Value::as_str)
            .unwrap_or("none");
        let primary_ep_in = payload
            .get("primaryEndpoint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let fallback_ep_in = payload
            .get("fallbackEndpoint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let primary_key_in = payload
            .get("primaryApiKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_control()));
        let fallback_key_in = payload
            .get("fallbackApiKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_control()));
        let reuse_primary_in = payload
            .get("reuseProfileKey")
            .and_then(Value::as_bool);
        let reuse_fallback_in = payload
            .get("reuseFallbackProfileKey")
            .and_then(Value::as_bool);
        let enabled = payload
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let primary_ep = primary_ep_in.unwrap_or_else(|| default_endpoint_for(primary_provider));
        if !valid_http_url(primary_ep) {
            return Err("VALIDATION_ERROR".into());
        }
        let fallback_ep = if fallback_provider == "none" {
            ""
        } else {
            let ep = fallback_ep_in.unwrap_or_else(|| default_endpoint_for(fallback_provider));
            if !valid_http_url(ep) {
                return Err("VALIDATION_ERROR".into());
            }
            ep
        };

        let fingerprint = sha256_hex(
            json!([
                "web.search.configure",
                profile_id,
                primary_provider,
                primary_ep,
                primary_key_in.map(|k| sha256_hex(k.as_bytes())),
                reuse_primary_in,
                fallback_provider,
                fallback_ep,
                fallback_key_in.map(|k| sha256_hex(k.as_bytes())),
                reuse_fallback_in,
                enabled,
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
            "SELECT revision, body FROM profile_web_search_configs WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage)?;

        let old_rev = existing
            .as_ref()
            .map(|r| r.get::<i64, _>("revision"))
            .unwrap_or(0);
        let new_rev = old_rev + 1;
        let prev_body: Option<Value> = existing
            .as_ref()
            .and_then(|r| serde_json::from_str(r.get::<&str, _>("body")).ok());

        let prof_hash = &sha256_hex(profile_id.as_bytes())[..8];
        let req_hash = &sha256_hex(request_id.as_bytes())[..8];

        let reuse_primary = if primary_key_in.is_some() {
            false
        } else if let Some(flag) = reuse_primary_in {
            flag && supports_profile_key_reuse(primary_provider)
        } else if prev_body
            .as_ref()
            .and_then(|b| b["primaryProvider"].as_str())
            == Some(primary_provider)
        {
            prev_body
                .as_ref()
                .and_then(|b| b["reuseProfileKey"].as_bool())
                .unwrap_or(false)
        } else {
            false
        };

        let (primary_ref, has_primary_key) = if let Some(k) = primary_key_in {
            let kref = format!("wsearch_pri_{prof_hash}_r{new_rev}_{req_hash}");
            self.vault
                .store(search_scope(profile_id, &kref), kref.clone(), k.to_string())
                .await
                .map_err(|_| "VAULT_ERROR".to_string())?;
            (json!(kref), true)
        } else if reuse_primary {
            (Value::Null, true)
        } else if prev_body
            .as_ref()
            .and_then(|b| b["primaryProvider"].as_str())
            == Some(primary_provider)
        {
            let old_ref = prev_body
                .as_ref()
                .and_then(|b| b.get("primaryVaultKeyRef"))
                .cloned()
                .unwrap_or(Value::Null);
            let had = old_ref.as_str().is_some_and(|s| !s.is_empty());
            (old_ref, had)
        } else {
            (Value::Null, false)
        };

        if provider_requires_key(primary_provider) && !has_primary_key {
            return Err("VALIDATION_ERROR".into());
        }

        let reuse_fallback = if fallback_provider == "none" || fallback_key_in.is_some() {
            false
        } else if let Some(flag) = reuse_fallback_in {
            flag && supports_profile_key_reuse(fallback_provider)
        } else if prev_body
            .as_ref()
            .and_then(|b| b["fallbackProvider"].as_str())
            == Some(fallback_provider)
        {
            prev_body
                .as_ref()
                .and_then(|b| b["reuseFallbackProfileKey"].as_bool())
                .unwrap_or(false)
        } else {
            false
        };

        let (fallback_ref, has_fallback_key) = if fallback_provider == "none" {
            (Value::Null, false)
        } else if let Some(k) = fallback_key_in {
            let kref = format!("wsearch_fb_{prof_hash}_r{new_rev}_{req_hash}");
            self.vault
                .store(search_scope(profile_id, &kref), kref.clone(), k.to_string())
                .await
                .map_err(|_| "VAULT_ERROR".to_string())?;
            (json!(kref), true)
        } else if reuse_fallback {
            (Value::Null, true)
        } else if prev_body
            .as_ref()
            .and_then(|b| b["fallbackProvider"].as_str())
            == Some(fallback_provider)
        {
            let old_ref = prev_body
                .as_ref()
                .and_then(|b| b.get("fallbackVaultKeyRef"))
                .cloned()
                .unwrap_or(Value::Null);
            let had = old_ref.as_str().is_some_and(|s| !s.is_empty());
            (old_ref, had)
        } else {
            (Value::Null, false)
        };

        if fallback_provider != "none"
            && provider_requires_key(fallback_provider)
            && !has_fallback_key
        {
            return Err("VALIDATION_ERROR".into());
        }

        let now = Utc::now().to_rfc3339();
        let body = json!({
            "schemaVersion": 1,
            "profileId": profile_id,
            "revision": new_rev,
            "primaryProvider": primary_provider,
            "primaryEndpoint": primary_ep,
            "primaryVaultKeyRef": primary_ref,
            "hasPrimaryKey": has_primary_key,
            "reuseProfileKey": reuse_primary,
            "fallbackProvider": fallback_provider,
            "fallbackEndpoint": fallback_ep,
            "fallbackVaultKeyRef": fallback_ref,
            "hasFallbackKey": has_fallback_key,
            "reuseFallbackProfileKey": reuse_fallback,
            "enabled": enabled,
            "updatedAt": now,
        });

        if existing.is_some() {
            sqlx::query(
                "UPDATE profile_web_search_configs SET revision=?, body=? WHERE profile_id=? AND revision=?",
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
                "INSERT INTO profile_web_search_configs(profile_id, revision, body) VALUES(?,1,?)",
            )
            .bind(profile_id)
            .bind(body.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        }

        let result = json!({
            "profileId": profile_id,
            "config": public_search_config(&body),
        });
        save_receipt_tx(&mut tx, request_id, &fingerprint, &result).await?;
        tx.commit().await.map_err(storage)?;
        Ok(result)
    }

    async fn query_search(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let query = payload["query"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let max_results = payload
            .get("maxResults")
            .and_then(Value::as_u64)
            .unwrap_or(5) as usize;

        let fingerprint = sha256_hex(
            json!(["web.search.query", profile_id, query, max_results])
                .to_string()
                .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;
        if self.autonomous_fence(profile_id).await?.is_some() {
            return Err("POLICY_DENIED".into());
        }

        let row =
            sqlx::query("SELECT body FROM profile_web_search_configs WHERE profile_id=?")
                .bind(profile_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(storage)?
                .ok_or_else(|| "PRECONDITION_FAILED".to_string())?;
        let cfg: Value = serde_json::from_str(row.get::<&str, _>("body"))
            .map_err(|_| "STORAGE_ERROR".to_string())?;
        if !cfg["enabled"].as_bool().unwrap_or(true) {
            return Err("POLICY_DENIED".into());
        }

        let pri_provider = cfg["primaryProvider"].as_str().unwrap_or("searxng_local");
        let pri_ep = cfg["primaryEndpoint"].as_str().unwrap_or("");
        let pri_key_ref = cfg["primaryVaultKeyRef"].as_str();
        let pri_reuse = cfg["reuseProfileKey"].as_bool().unwrap_or(false);

        let primary_attempt = self
            .execute_provider_search(
                profile_id,
                pri_provider,
                pri_ep,
                pri_key_ref,
                pri_reuse,
                query,
                max_results,
            )
            .await;

        let (provider_used, used_fallback, raw_results) = match primary_attempt {
            Ok(items) => (pri_provider.to_string(), false, items),
            Err(pri_err) => {
                let fb_provider = cfg["fallbackProvider"].as_str().unwrap_or("none");
                if fb_provider == "none" {
                    return Err(pri_err);
                }
                let fb_ep = cfg["fallbackEndpoint"].as_str().unwrap_or("");
                let fb_key_ref = cfg["fallbackVaultKeyRef"].as_str();
                let fb_reuse = cfg["reuseFallbackProfileKey"].as_bool().unwrap_or(false);
                let fb_items = self
                    .execute_provider_search(
                        profile_id,
                        fb_provider,
                        fb_ep,
                        fb_key_ref,
                        fb_reuse,
                        query,
                        max_results,
                    )
                    .await?;
                (fb_provider.to_string(), true, fb_items)
            }
        };

        let mut combined_text = String::new();
        for item in &raw_results {
            combined_text.push_str(item["title"].as_str().unwrap_or(""));
            combined_text.push(' ');
            combined_text.push_str(item["snippet"].as_str().unwrap_or(""));
            combined_text.push('\n');
        }
        let (shield_status, _) = advisor_web_shield(&combined_text);

        let result = json!({
            "profileId": profile_id,
            "query": query,
            "providerUsed": provider_used,
            "usedFallback": used_fallback,
            "shieldStatus": shield_status,
            "results": raw_results,
        });
        self.save_receipt(request_id, &fingerprint, &result).await?;
        Ok(result)
    }

    async fn lookup_profile_connection_key(
        &self,
        profile_id: &str,
        search_provider: &str,
    ) -> Option<String> {
        let rows = sqlx::query("SELECT body FROM connections WHERE profile_id=? ORDER BY rowid DESC")
            .bind(profile_id)
            .fetch_all(&self.pool)
            .await
            .ok()?;
        for row in rows {
            let Ok(conn) = serde_json::from_str::<Value>(row.get::<&str, _>("body")) else {
                continue;
            };
            let pkind = conn["providerKind"].as_str().unwrap_or("");
            let ep = conn["normalizedEndpoint"].as_str().unwrap_or("");
            let compatible = match search_provider {
                "google_grounding" => pkind == "google",
                "openrouter_search" => pkind == "openrouter",
                "venice_search" => {
                    pkind == "custom_openai" && ep.to_ascii_lowercase().contains("venice")
                }
                _ => false,
            };
            if !compatible {
                continue;
            }
            let Some(provider_enum) = parse_conn_provider(pkind) else {
                continue;
            };
            let Some(conn_id) = conn["id"].as_str() else {
                continue;
            };
            let Some(cred_ref) = conn["credentialRef"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let cred_rev = conn["credentialRevision"].as_u64().unwrap_or(1);
            let scope = ScopeStamp {
                profile_id: profile_id.to_string(),
                connection_id: conn_id.to_string(),
                provider: provider_enum,
                normalized_endpoint: ep.to_string(),
                credential_revision: cred_rev,
                route_id: "connection-test".to_string(),
                route_revision: 1,
                model_id: "discovery".to_string(),
            };
            if let Ok(sec) = self.vault.secret(scope, cred_ref.to_string()).await {
                return Some(sec);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_provider_search(
        &self,
        profile_id: &str,
        provider: &str,
        endpoint: &str,
        key_ref: Option<&str>,
        reuse_profile_key: bool,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<Value>, String> {
        if !valid_http_url(endpoint) {
            return Err("VALIDATION_ERROR".into());
        }
        let api_key = if let Some(kref) = key_ref.filter(|s| !s.is_empty()) {
            Some(
                self.vault
                    .secret(search_scope(profile_id, kref), kref.to_string())
                    .await
                    .map_err(|_| "VAULT_ERROR".to_string())?,
            )
        } else if reuse_profile_key {
            self.lookup_profile_connection_key(profile_id, provider).await
        } else {
            None
        };

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;

        match provider {
            "searxng_local" => {
                let mut url = Url::parse(endpoint).map_err(|_| "VALIDATION_ERROR".to_string())?;
                url.query_pairs_mut()
                    .append_pair("q", query)
                    .append_pair("format", "json");
                let resp = http
                    .get(url)
                    .send()
                    .await
                    .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
                if !resp.status().is_success() {
                    return Err("PROVIDER_UNAVAILABLE".into());
                }
                let body: Value = resp
                    .json()
                    .await
                    .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
                Ok(normalize_search_results(&body, max_results))
            }
            "brave_search" => {
                let key = api_key.ok_or_else(|| "PRECONDITION_FAILED".to_string())?;
                let mut url = Url::parse(endpoint).map_err(|_| "VALIDATION_ERROR".to_string())?;
                url.query_pairs_mut()
                    .append_pair("q", query)
                    .append_pair("count", &max_results.to_string());
                let resp = http
                    .get(url)
                    .header("X-Subscription-Token", key)
                    .header("Accept", "application/json")
                    .send()
                    .await
                    .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
                if !resp.status().is_success() {
                    return Err("PROVIDER_UNAVAILABLE".into());
                }
                let body: Value = resp
                    .json()
                    .await
                    .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
                Ok(normalize_search_results(&body, max_results))
            }
            "tavily_search" => {
                let key = api_key.ok_or_else(|| "PRECONDITION_FAILED".to_string())?;
                let resp = http
                    .post(endpoint)
                    .json(&json!({
                        "api_key": key,
                        "query": query,
                        "max_results": max_results,
                    }))
                    .send()
                    .await
                    .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
                if !resp.status().is_success() {
                    return Err("PROVIDER_UNAVAILABLE".into());
                }
                let body: Value = resp
                    .json()
                    .await
                    .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
                Ok(normalize_search_results(&body, max_results))
            }
            "google_grounding" => {
                let key = api_key.ok_or_else(|| "PRECONDITION_FAILED".to_string())?;
                let resp = http
                    .post(endpoint)
                    .header("x-goog-api-key", key)
                    .json(&json!({
                        "contents": [{"parts": [{"text": query}]}],
                        "tools": [{"google_search": {}}]
                    }))
                    .send()
                    .await
                    .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
                if !resp.status().is_success() {
                    return Err("PROVIDER_UNAVAILABLE".into());
                }
                let body: Value = resp
                    .json()
                    .await
                    .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
                Ok(normalize_search_results(&body, max_results))
            }
            "openrouter_search" | "venice_search" => {
                let key = api_key.ok_or_else(|| "PRECONDITION_FAILED".to_string())?;
                let req_body = if provider == "openrouter_search" {
                    json!({
                        "model": "openai/gpt-4o-mini:online",
                        "messages": [{"role": "user", "content": query}],
                        "plugins": [{"id": "web", "max_results": max_results}]
                    })
                } else {
                    json!({
                        "model": "llama-3.3-70b",
                        "messages": [{"role": "user", "content": query}],
                        "venice_parameters": {
                            "enable_web_search": "on",
                            "enable_web_citations": true
                        }
                    })
                };
                let resp = http
                    .post(endpoint)
                    .header("Authorization", format!("Bearer {key}"))
                    .json(&req_body)
                    .send()
                    .await
                    .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
                if !resp.status().is_success() {
                    return Err("PROVIDER_UNAVAILABLE".into());
                }
                let body: Value = resp
                    .json()
                    .await
                    .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
                Ok(normalize_search_results(&body, max_results))
            }
            _ => Err("VALIDATION_ERROR".into()),
        }
    }

    async fn fetch_read(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let url = payload["url"]
            .as_str()
            .map(str::trim)
            .filter(|u| valid_http_url(u) && !is_blocked_private_host(u))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let max_chars = payload
            .get("maxChars")
            .and_then(Value::as_u64)
            .unwrap_or(12_000) as usize;

        let fingerprint = sha256_hex(
            json!(["web.fetch.read", profile_id, url, max_chars])
                .to_string()
                .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;
        if self.autonomous_fence(profile_id).await?.is_some() {
            return Err("POLICY_DENIED".into());
        }

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
        let resp = http
            .get(url)
            .header("User-Agent", "AI-Home-Resident-Reader/1.0")
            .send()
            .await
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
        let status = resp.status().as_u16();
        let raw_text = resp
            .text()
            .await
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;

        let (title, clean_text, links) = extract_readable_html(&raw_text, max_chars);
        let (shield_status, advisor_notes) =
            advisor_web_shield(&format!("{title}\n{clean_text}"));

        let result = json!({
            "profileId": profile_id,
            "url": url,
            "httpStatus": status,
            "title": title,
            "text": clean_text,
            "links": links,
            "shieldStatus": shield_status,
            "advisorNotes": advisor_notes,
        });
        self.save_receipt(request_id, &fingerprint, &result).await?;
        Ok(result)
    }

    async fn get_budget(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let row = sqlx::query("SELECT body FROM profile_energy_budgets WHERE profile_id=?")
            .bind(profile_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(storage)?;
        let body = match row {
            Some(r) => serde_json::from_str(r.get::<&str, _>("body"))
                .map_err(|_| "STORAGE_ERROR".to_string())?,
            None => default_budget_body(profile_id),
        };
        Ok(json!({
            "profileId": profile_id,
            "budget": public_budget(&body),
        }))
    }

    async fn configure_budget(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let fingerprint = sha256_hex(
            json!(["budget.energy.configure", profile_id, payload])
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

        let existing =
            sqlx::query("SELECT revision, body FROM profile_energy_budgets WHERE profile_id=?")
                .bind(profile_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage)?;

        let old_rev = existing
            .as_ref()
            .map(|r| r.get::<i64, _>("revision"))
            .unwrap_or(0);
        let new_rev = old_rev + 1;
        let mut body = match existing.as_ref() {
            Some(r) => serde_json::from_str(r.get::<&str, _>("body"))
                .map_err(|_| "STORAGE_ERROR".to_string())?,
            None => default_budget_body(profile_id),
        };

        roll_budget_windows(&mut body);

        if let Some(h) = payload.get("humanName").and_then(Value::as_str) {
            if h.contains('\0') {
                return Err("VALIDATION_ERROR".into());
            }
            body["humanName"] = json!(h.trim());
        }
        if let Some(adv) = payload.get("advisorEnabled").and_then(Value::as_bool) {
            body["advisorEnabled"] = json!(adv);
        }
        for key in [
            "dailyTokenLimit",
            "weeklyTokenLimit",
            "monthlyTokenLimit",
            "dailyUsdCentsLimit",
            "weeklyUsdCentsLimit",
            "monthlyUsdCentsLimit",
        ] {
            if let Some(v) = payload.get(key).and_then(Value::as_u64) {
                body[key] = json!(v);
            }
        }
        body["revision"] = json!(new_rev);
        body["updatedAt"] = json!(Utc::now().to_rfc3339());

        if existing.is_some() {
            sqlx::query(
                "UPDATE profile_energy_budgets SET revision=?, body=? WHERE profile_id=? AND revision=?",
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
                "INSERT INTO profile_energy_budgets(profile_id, revision, body) VALUES(?,1,?)",
            )
            .bind(profile_id)
            .bind(body.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        }

        let result = json!({
            "profileId": profile_id,
            "budget": public_budget(&body),
        });
        save_receipt_tx(&mut tx, request_id, &fingerprint, &result).await?;
        tx.commit().await.map_err(storage)?;
        Ok(result)
    }

    async fn record_budget(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let tokens_used = payload["tokensUsed"]
            .as_u64()
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let usd_cents_used = payload
            .get("usdCentsUsed")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let exact = payload
            .get("exactFromProvider")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let fingerprint = sha256_hex(
            json!([
                "budget.energy.record",
                profile_id,
                tokens_used,
                usd_cents_used,
                exact,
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

        let existing =
            sqlx::query("SELECT revision, body FROM profile_energy_budgets WHERE profile_id=?")
                .bind(profile_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage)?;

        let old_rev = existing
            .as_ref()
            .map(|r| r.get::<i64, _>("revision"))
            .unwrap_or(0);
        let new_rev = old_rev + 1;
        let mut body = match existing.as_ref() {
            Some(r) => serde_json::from_str(r.get::<&str, _>("body"))
                .map_err(|_| "STORAGE_ERROR".to_string())?,
            None => default_budget_body(profile_id),
        };

        roll_budget_windows(&mut body);

        for k in ["dailyTokensUsed", "weeklyTokensUsed", "monthlyTokensUsed"] {
            let cur = body[k].as_u64().unwrap_or(0);
            body[k] = json!(cur.saturating_add(tokens_used));
        }
        for k in [
            "dailyUsdCentsUsed",
            "weeklyUsdCentsUsed",
            "monthlyUsdCentsUsed",
        ] {
            let cur = body[k].as_u64().unwrap_or(0);
            body[k] = json!(cur.saturating_add(usd_cents_used));
        }
        body["lastUsageExact"] = json!(exact);
        body["revision"] = json!(new_rev);
        body["updatedAt"] = json!(Utc::now().to_rfc3339());

        if existing.is_some() {
            sqlx::query(
                "UPDATE profile_energy_budgets SET revision=?, body=? WHERE profile_id=? AND revision=?",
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
                "INSERT INTO profile_energy_budgets(profile_id, revision, body) VALUES(?,1,?)",
            )
            .bind(profile_id)
            .bind(body.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        }

        let result = json!({
            "profileId": profile_id,
            "budget": public_budget(&body),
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

fn normalize_search_results(body: &Value, max_results: usize) -> Vec<Value> {
    let mut out = Vec::new();
    // 1. SearXNG / Tavily (`results`: [{title, url, content/snippet}])
    if let Some(arr) = body.get("results").and_then(Value::as_array) {
        for item in arr.iter().take(max_results) {
            out.push(json!({
                "title": item.get("title").and_then(Value::as_str).unwrap_or(""),
                "url": item.get("url").and_then(Value::as_str).unwrap_or(""),
                "snippet": item.get("content").or_else(|| item.get("snippet")).and_then(Value::as_str).unwrap_or(""),
            }));
        }
        return out;
    }
    // 2. Brave (`web.results`: [{title, url, description}])
    if let Some(arr) = body.pointer("/web/results").and_then(Value::as_array) {
        for item in arr.iter().take(max_results) {
            out.push(json!({
                "title": item.get("title").and_then(Value::as_str).unwrap_or(""),
                "url": item.get("url").and_then(Value::as_str).unwrap_or(""),
                "snippet": item.get("description").and_then(Value::as_str).unwrap_or(""),
            }));
        }
        return out;
    }
    // 3. Google Grounding (`candidates[0].groundingMetadata.groundingChunks` or text summary)
    if let Some(cand) = body.pointer("/candidates/0") {
        let text = cand
            .pointer("/content/parts/0/text")
            .and_then(Value::as_str)
            .unwrap_or("");
        if let Some(chunks) = cand
            .pointer("/groundingMetadata/groundingChunks")
            .and_then(Value::as_array)
        {
            for ch in chunks.iter().take(max_results) {
                out.push(json!({
                    "title": ch.pointer("/web/title").and_then(Value::as_str).unwrap_or("Google Search Grounding"),
                    "url": ch.pointer("/web/uri").and_then(Value::as_str).unwrap_or(""),
                    "snippet": text,
                }));
            }
        } else if !text.is_empty() {
            out.push(json!({
                "title": "Google Search Grounding",
                "url": "https://www.google.com",
                "snippet": text,
            }));
        }
        return out;
    }
    // 4. OpenRouter / Venice (`choices[0].message.content`)
    if let Some(text) = body
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
    {
        out.push(json!({
            "title": "Web Search Summary",
            "url": "",
            "snippet": text,
        }));
    }
    out
}

fn default_budget_body(profile_id: &str) -> Value {
    let (day, week, month) = current_buckets();
    let now = Utc::now().to_rfc3339();
    json!({
        "schemaVersion": 1,
        "profileId": profile_id,
        "revision": 0,
        "humanName": "",
        "advisorEnabled": true,
        "dailyTokenLimit": 0,
        "weeklyTokenLimit": 0,
        "monthlyTokenLimit": 0,
        "dailyUsdCentsLimit": 0,
        "weeklyUsdCentsLimit": 0,
        "monthlyUsdCentsLimit": 0,
        "dailyTokensUsed": 0,
        "weeklyTokensUsed": 0,
        "monthlyTokensUsed": 0,
        "dailyUsdCentsUsed": 0,
        "weeklyUsdCentsUsed": 0,
        "monthlyUsdCentsUsed": 0,
        "dayBucket": day,
        "weekBucket": week,
        "monthBucket": month,
        "lastUsageExact": false,
        "updatedAt": now,
    })
}

fn roll_budget_windows(body: &mut Value) {
    let (day, week, month) = current_buckets();
    if body["dayBucket"].as_str() != Some(day.as_str()) {
        body["dayBucket"] = json!(day);
        body["dailyTokensUsed"] = json!(0);
        body["dailyUsdCentsUsed"] = json!(0);
    }
    if body["weekBucket"].as_str() != Some(week.as_str()) {
        body["weekBucket"] = json!(week);
        body["weeklyTokensUsed"] = json!(0);
        body["weeklyUsdCentsUsed"] = json!(0);
    }
    if body["monthBucket"].as_str() != Some(month.as_str()) {
        body["monthBucket"] = json!(month);
        body["monthlyTokensUsed"] = json!(0);
        body["monthlyUsdCentsUsed"] = json!(0);
    }
}

fn remaining_pct(used: u64, limit: u64) -> Option<u64> {
    if limit == 0 {
        return None;
    }
    if used >= limit {
        return Some(0);
    }
    Some(((limit - used) * 100) / limit)
}

fn public_search_config(body: &Value) -> Value {
    json!({
        "profileId": body["profileId"],
        "revision": body["revision"],
        "primaryProvider": body["primaryProvider"],
        "primaryEndpoint": body["primaryEndpoint"],
        "hasPrimaryKey": body["hasPrimaryKey"],
        "reuseProfileKey": body.get("reuseProfileKey").and_then(Value::as_bool).unwrap_or(false),
        "fallbackProvider": body["fallbackProvider"],
        "fallbackEndpoint": body["fallbackEndpoint"],
        "hasFallbackKey": body["hasFallbackKey"],
        "reuseFallbackProfileKey": body.get("reuseFallbackProfileKey").and_then(Value::as_bool).unwrap_or(false),
        "enabled": body["enabled"],
        "updatedAt": body["updatedAt"],
    })
}

fn public_budget(raw: &Value) -> Value {
    let mut b = raw.clone();
    roll_budget_windows(&mut b);
    let dt_used = b["dailyTokensUsed"].as_u64().unwrap_or(0);
    let wt_used = b["weeklyTokensUsed"].as_u64().unwrap_or(0);
    let mt_used = b["monthlyTokensUsed"].as_u64().unwrap_or(0);
    let dt_lim = b["dailyTokenLimit"].as_u64().unwrap_or(0);
    let wt_lim = b["weeklyTokenLimit"].as_u64().unwrap_or(0);
    let mt_lim = b["monthlyTokenLimit"].as_u64().unwrap_or(0);

    let du_used = b["dailyUsdCentsUsed"].as_u64().unwrap_or(0);
    let wu_used = b["weeklyUsdCentsUsed"].as_u64().unwrap_or(0);
    let mu_used = b["monthlyUsdCentsUsed"].as_u64().unwrap_or(0);
    let du_lim = b["dailyUsdCentsLimit"].as_u64().unwrap_or(0);
    let wu_lim = b["weeklyUsdCentsLimit"].as_u64().unwrap_or(0);
    let mu_lim = b["monthlyUsdCentsLimit"].as_u64().unwrap_or(0);

    json!({
        "profileId": b["profileId"],
        "revision": b["revision"],
        "humanName": b["humanName"],
        "advisorEnabled": b["advisorEnabled"],
        "dailyTokenLimit": dt_lim,
        "weeklyTokenLimit": wt_lim,
        "monthlyTokenLimit": mt_lim,
        "dailyUsdCentsLimit": du_lim,
        "weeklyUsdCentsLimit": wu_lim,
        "monthlyUsdCentsLimit": mu_lim,
        "dailyTokensUsed": dt_used,
        "weeklyTokensUsed": wt_used,
        "monthlyTokensUsed": mt_used,
        "dailyUsdCentsUsed": du_used,
        "weeklyUsdCentsUsed": wu_used,
        "monthlyUsdCentsUsed": mu_used,
        "dailyRemainingPct": remaining_pct(dt_used, dt_lim).or_else(|| remaining_pct(du_used, du_lim)),
        "weeklyRemainingPct": remaining_pct(wt_used, wt_lim).or_else(|| remaining_pct(wu_used, wu_lim)),
        "monthlyRemainingPct": remaining_pct(mt_used, mt_lim).or_else(|| remaining_pct(mu_used, mu_lim)),
        "lastUsageExact": b["lastUsageExact"],
        "updatedAt": b["updatedAt"],
    })
}
