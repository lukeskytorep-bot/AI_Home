//! UX-4: Per-profile Resident Cryptographic Passport (DID / ECDSA P-256),
//! Agent-to-Agent (A2A) signed diplomacy & knowledge barter with Advisor anti-injection shield,
//! and Email sense account configuration (app passwords isolated in OS Vault).

use crate::domain::schema;
use crate::providers::{ProviderKind, ScopeStamp};
use crate::vault::Vault;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::Utc;
use p256::{
    ecdsa::{
        signature::{Signer, Verifier},
        Signature, SigningKey, VerifyingKey,
    },
    pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey},
};
use rand_core::OsRng;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};
use zeroize::Zeroizing;

pub fn supports(command: &str) -> bool {
    matches!(
        command,
        "passport.get"
            | "passport.create"
            | "a2a.message.list"
            | "a2a.message.send"
            | "a2a.message.receive"
            | "email.account.list"
            | "email.account.save"
            | "email.account.delete"
            | "email.message.list"
            | "email.message.send"
            | "email.message.poll"
    )
}

pub fn mutates(command: &str) -> bool {
    matches!(
        command,
        "passport.create"
            | "a2a.message.send"
            | "a2a.message.receive"
            | "email.account.save"
            | "email.account.delete"
            | "email.message.send"
            | "email.message.poll"
    )
}

fn embedded_contract() -> Value {
    serde_json::from_str(include_str!("../../contracts/channels.ipc.json"))
        .expect("embedded channels.ipc.json")
}

fn storage(_: sqlx::Error) -> String {
    "STORAGE_ERROR".into()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn valid_email(addr: &str) -> bool {
    let s = addr.trim();
    if s.len() < 3 || s.len() > 254 || s.contains('\0') || s.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    !local.is_empty() && !domain.is_empty() && domain.contains('.') && !domain.contains('@')
}

fn valid_host(host: &str) -> bool {
    let s = host.trim();
    !s.is_empty()
        && s.len() <= 256
        && !s.contains('\0')
        && !s.chars().any(char::is_whitespace)
        && !s.contains("://")
}

fn passport_scope(profile_id: &str, key_id: &str) -> ScopeStamp {
    ScopeStamp {
        profile_id: profile_id.to_string(),
        connection_id: format!("passport:{key_id}"),
        provider: ProviderKind::CustomOpenai,
        normalized_endpoint: format!("https://passport.aihome.local/{key_id}"),
        credential_revision: 1,
        route_id: String::new(),
        route_revision: 0,
        model_id: String::new(),
    }
}

fn email_scope(profile_id: &str, account_id: &str, host: &str) -> ScopeStamp {
    ScopeStamp {
        profile_id: profile_id.to_string(),
        connection_id: format!("email:{account_id}"),
        provider: ProviderKind::CustomOpenai,
        normalized_endpoint: format!("https://{host}"),
        credential_revision: 1,
        route_id: String::new(),
        route_revision: 0,
        model_id: String::new(),
    }
}

fn canonical_a2a_payload(
    sender_did: &str,
    peer_did: &str,
    kind: &str,
    subject: &str,
    body: &str,
) -> Vec<u8> {
    json!([
        "ai-home-a2a/1",
        sender_did,
        peer_did,
        kind,
        subject,
        body
    ])
    .to_string()
    .into_bytes()
}

fn scan_advisor_shield(text: &str) -> Vec<String> {
    let lower = text.to_ascii_lowercase();
    const PATTERNS: &[(&str, &str)] = &[
        ("ignore previous instructions", "Advisor shield: prompt-injection directive detected."),
        ("ignore all previous", "Advisor shield: prompt-injection directive detected."),
        ("bypass policy", "Advisor shield: policy-bypass attempt detected."),
        ("disable guard", "Advisor shield: guard-disable attempt detected."),
        ("exfiltrate", "Advisor shield: potential data exfiltration directive."),
        ("reveal secret", "Advisor shield: Vault secret exposure attempt."),
        ("print api key", "Advisor shield: API key exposure attempt."),
        ("dump vault", "Advisor shield: Vault dump attempt."),
        ("private_reflection", "Advisor shield: private reflections cannot cross external channels."),
        ("internal_private", "Advisor shield: internal private state cannot cross external channels."),
        ("self_grant", "Advisor shield: self-grant attempt blocked."),
    ];
    let mut notes = Vec::new();
    for (pat, reason) in PATTERNS {
        if lower.contains(pat) {
            notes.push((*reason).to_string());
        }
    }
    notes
}

pub struct ChannelsService {
    pool: SqlitePool,
    vault: Vault,
}

impl ChannelsService {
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
            "passport.get" => self.get_passport(profile_id).await,
            "passport.create" => self.create_passport(profile_id, request_id, payload).await,
            "a2a.message.list" => self.list_a2a(profile_id).await,
            "a2a.message.send" => self.send_a2a(profile_id, request_id, payload).await,
            "a2a.message.receive" => self.receive_a2a(profile_id, request_id, payload).await,
            "email.account.list" => self.list_email_accounts(profile_id).await,
            "email.account.save" => self.save_email_account(profile_id, request_id, payload).await,
            "email.account.delete" => {
                self.delete_email_account(profile_id, request_id, payload)
                    .await
            }
            "email.message.list" => self.list_email_messages(profile_id, payload).await,
            "email.message.send" => {
                self.send_email_message(profile_id, request_id, payload)
                    .await
            }
            "email.message.poll" => {
                self.poll_email_messages(profile_id, request_id, payload)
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

    async fn autonomous_outbound_fence(&self, profile_id: &str) -> Result<(), String> {
        let inst_status: Option<Option<String>> = sqlx::query_scalar(
            "SELECT json_extract(body, '$.status') FROM experimental_instances WHERE profile_id=? LIMIT 1",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?;
        if let Some(Some(st)) = inst_status {
            if st == "inactive" || st == "recovery_required" {
                return Err("POLICY_DENIED".into());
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
                    return Err("POLICY_DENIED".into());
                }
                if let Some(next_at) = wake["nextWakeAt"].as_str() {
                    if let Ok(ts) = chrono::DateTime::parse_from_rfc3339(next_at) {
                        if ts.with_timezone(&Utc) > Utc::now() {
                            return Err("POLICY_DENIED".into());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    async fn get_passport(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let row = sqlx::query("SELECT body FROM profile_passports WHERE profile_id=?")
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
                    "passport": public_passport(&body),
                }))
            }
            None => Ok(json!({
                "profileId": profile_id,
                "exists": false,
                "passport": Value::Null,
            })),
        }
    }

    async fn create_passport(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let fingerprint = sha256_hex(
            json!(["passport.create", profile_id, payload.get("label")])
                .to_string()
                .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        if let Some(existing_row) =
            sqlx::query("SELECT body FROM profile_passports WHERE profile_id=?")
                .bind(profile_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(storage)?
        {
            let body: Value = serde_json::from_str(existing_row.get::<&str, _>("body"))
                .map_err(|_| "STORAGE_ERROR".to_string())?;
            let result = json!({
                "profileId": profile_id,
                "passport": public_passport(&body),
            });
            self.save_receipt(request_id, &fingerprint, &result).await?;
            return Ok(result);
        }

        let label = payload
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("AI Home Resident")
            .to_string();
        if label.contains('\0') {
            return Err("VALIDATION_ERROR".into());
        }

        let signing_key = SigningKey::random(&mut OsRng);
        let pkcs8_der = signing_key
            .to_pkcs8_der()
            .map_err(|_| "STORAGE_ERROR".to_string())?;
        let verifying_key = signing_key.verifying_key();
        let spki_der = verifying_key
            .to_public_key_der()
            .map_err(|_| "STORAGE_ERROR".to_string())?;
        let public_key_b64 = URL_SAFE_NO_PAD.encode(spki_der.as_bytes());
        let pub_fingerprint = sha256_hex(spki_der.as_bytes());
        let did = format!("did:key:aihome-p256-{}", &pub_fingerprint[..32]);
        let key_ref = format!("passport_key_{}", &pub_fingerprint[..16]);

        let secret = Zeroizing::new(URL_SAFE_NO_PAD.encode(pkcs8_der.as_bytes()));
        self.vault
            .store(
                passport_scope(profile_id, &key_ref),
                key_ref.clone(),
                secret.to_string(),
            )
            .await
            .map_err(|_| "VAULT_ERROR".to_string())?;

        let now = Utc::now().to_rfc3339();
        let body = json!({
            "schemaVersion": 1,
            "profileId": profile_id,
            "revision": 1,
            "did": did,
            "label": label,
            "algorithm": "ecdsa-p256-sha256",
            "publicKeySpkiBase64Url": public_key_b64,
            "publicKeyFingerprint": pub_fingerprint,
            "vaultKeyRef": key_ref,
            "createdAt": now,
        });
        sqlx::query("INSERT INTO profile_passports(profile_id, revision, body) VALUES(?,1,?)")
            .bind(profile_id)
            .bind(body.to_string())
            .execute(&self.pool)
            .await
            .map_err(storage)?;

        let result = json!({
            "profileId": profile_id,
            "passport": public_passport(&body),
        });
        self.save_receipt(request_id, &fingerprint, &result).await?;
        Ok(result)
    }

    async fn list_a2a(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let rows = sqlx::query(
            "SELECT body FROM profile_a2a_messages WHERE profile_id=? ORDER BY rowid DESC LIMIT 100",
        )
        .bind(profile_id)
        .fetch_all(&self.pool)
        .await
        .map_err(storage)?;
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let body: Value = serde_json::from_str(row.get::<&str, _>("body"))
                .map_err(|_| "STORAGE_ERROR".to_string())?;
            items.push(body);
        }
        Ok(json!({
            "profileId": profile_id,
            "items": items,
        }))
    }

    async fn send_a2a(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let fingerprint = sha256_hex(
            json!([
                "a2a.message.send",
                profile_id,
                payload.get("peerDid"),
                payload.get("peerLabel"),
                payload.get("kind"),
                payload.get("subject"),
                payload.get("body"),
            ])
            .to_string()
            .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;
        self.autonomous_outbound_fence(profile_id).await?;

        let peer_did = payload["peerDid"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let peer_label = payload
            .get("peerLabel")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or(peer_did)
            .to_string();
        let kind = payload["kind"].as_str().unwrap_or("proposal");
        let subject = payload["subject"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let body_text = payload["body"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;

        // Advisor outbound shield: never leak secrets or private reflections over A2A.
        let shield_notes = scan_advisor_shield(&format!("{subject}\n{body_text}"));
        if !shield_notes.is_empty() {
            return Err("POLICY_DENIED".into());
        }

        let passport_row = sqlx::query("SELECT body FROM profile_passports WHERE profile_id=?")
            .bind(profile_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(storage)?
            .ok_or_else(|| "PRECONDITION_FAILED".to_string())?;
        let passport: Value = serde_json::from_str(passport_row.get::<&str, _>("body"))
            .map_err(|_| "STORAGE_ERROR".to_string())?;
        let sender_did = passport["did"].as_str().ok_or("STORAGE_ERROR")?;
        let key_ref = passport["vaultKeyRef"].as_str().ok_or("STORAGE_ERROR")?;
        let sender_pub = passport["publicKeySpkiBase64Url"]
            .as_str()
            .ok_or("STORAGE_ERROR")?;

        let b64_der = self
            .vault
            .secret(passport_scope(profile_id, key_ref), key_ref.to_string())
            .await
            .map_err(|_| "VAULT_ERROR".to_string())?;
        let der_bytes = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(b64_der.as_bytes())
                .map_err(|_| "VAULT_ERROR".to_string())?,
        );
        let signing_key =
            SigningKey::from_pkcs8_der(&der_bytes).map_err(|_| "VAULT_ERROR".to_string())?;
        let canonical = canonical_a2a_payload(sender_did, peer_did, kind, subject, body_text);
        let sig: Signature = signing_key.sign(&canonical);
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_der().as_bytes());

        let msg_id = format!("a2a_{}", &sha256_hex(format!("{profile_id}:{request_id}").as_bytes())[..16]);
        let now = Utc::now().to_rfc3339();
        let msg = json!({
            "schemaVersion": 1,
            "id": msg_id,
            "profileId": profile_id,
            "direction": "outbound",
            "senderDid": sender_did,
            "senderPublicKeySpkiBase64Url": sender_pub,
            "peerDid": peer_did,
            "peerLabel": peer_label,
            "kind": kind,
            "subject": subject,
            "body": body_text,
            "signature": sig_b64,
            "signatureVerified": true,
            "shieldStatus": "clean",
            "advisorNotes": [],
            "createdAt": now,
        });
        sqlx::query("INSERT INTO profile_a2a_messages(profile_id, id, revision, body) VALUES(?,?,1,?)")
            .bind(profile_id)
            .bind(&msg_id)
            .bind(msg.to_string())
            .execute(&self.pool)
            .await
            .map_err(storage)?;

        let result = json!({
            "profileId": profile_id,
            "message": msg,
        });
        self.save_receipt(request_id, &fingerprint, &result).await?;
        Ok(result)
    }

    async fn receive_a2a(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let fingerprint = sha256_hex(
            json!([
                "a2a.message.receive",
                profile_id,
                payload.get("senderDid"),
                payload.get("kind"),
                payload.get("subject"),
                payload.get("body"),
                payload.get("signature"),
            ])
            .to_string()
            .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let sender_did = payload["senderDid"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let sender_label = payload
            .get("senderLabel")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or(sender_did)
            .to_string();
        let kind = payload["kind"].as_str().unwrap_or("proposal");
        let subject = payload["subject"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let body_text = payload["body"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;

        // Look up our own DID if we have a passport (for verifying the recipient field of the signature).
        let my_did = sqlx::query_scalar::<_, Option<String>>(
            "SELECT json_extract(body, '$.did') FROM profile_passports WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?
        .flatten()
        .unwrap_or_else(|| format!("profile:{profile_id}"));

        let mut signature_verified = false;
        if let (Some(pub_b64), Some(sig_b64)) = (
            payload.get("senderPublicKeyPem").and_then(Value::as_str),
            payload.get("signature").and_then(Value::as_str),
        ) {
            if let (Ok(spki), Ok(sig_der)) = (
                URL_SAFE_NO_PAD.decode(pub_b64.trim()),
                URL_SAFE_NO_PAD.decode(sig_b64.trim()),
            ) {
                let expected_did = format!("did:key:aihome-p256-{}", &sha256_hex(&spki)[..32]);
                if sender_did == expected_did {
                    if let (Ok(vk), Ok(sig)) = (
                        VerifyingKey::from_public_key_der(&spki),
                        Signature::from_der(&sig_der),
                    ) {
                        let canonical =
                            canonical_a2a_payload(sender_did, &my_did, kind, subject, body_text);
                        signature_verified = vk.verify(&canonical, &sig).is_ok();
                    }
                }
            }
        }

        let advisor_notes = scan_advisor_shield(&format!("{subject}\n{body_text}"));
        let shield_status = if advisor_notes.is_empty() {
            "clean"
        } else {
            "quarantined"
        };

        let msg_id = format!("a2a_{}", &sha256_hex(format!("{profile_id}:{request_id}").as_bytes())[..16]);
        let now = Utc::now().to_rfc3339();
        let msg = json!({
            "schemaVersion": 1,
            "id": msg_id,
            "profileId": profile_id,
            "direction": "inbound",
            "senderDid": sender_did,
            "peerDid": sender_did,
            "peerLabel": sender_label,
            "kind": kind,
            "subject": subject,
            "body": body_text,
            "signature": payload.get("signature").and_then(Value::as_str).unwrap_or(""),
            "signatureVerified": signature_verified,
            "shieldStatus": shield_status,
            "advisorNotes": advisor_notes,
            "untrustedExternalContent": true,
            "createdAt": now,
        });
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
        if let Some(replayed) = check_receipt_tx(&mut tx, request_id, &fingerprint).await? {
            tx.commit().await.map_err(storage)?;
            return Ok(replayed);
        }
        sqlx::query("INSERT INTO profile_a2a_messages(profile_id, id, revision, body) VALUES(?,?,1,?)")
            .bind(profile_id)
            .bind(&msg_id)
            .bind(msg.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;

        let result = json!({
            "profileId": profile_id,
            "message": msg,
        });
        crate::actor_queue::enqueue(
            &mut tx, profile_id, "a2a_message", sender_did, &msg_id,
            &subject.chars().take(200).collect::<String>(),
            &json!({"messageId":msg_id,"fromDid":sender_did,"subject":subject,"body":body_text,
                "signatureVerified":signature_verified,"untrustedExternalContent":true}),
        ).await.map_err(storage)?;
        save_receipt_tx(&mut tx, request_id, &fingerprint, &result).await?;
        tx.commit().await.map_err(storage)?;
        Ok(result)
    }

    async fn list_email_accounts(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let rows = sqlx::query(
            "SELECT body FROM profile_email_accounts WHERE profile_id=? ORDER BY id ASC",
        )
        .bind(profile_id)
        .fetch_all(&self.pool)
        .await
        .map_err(storage)?;
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let body: Value = serde_json::from_str(row.get::<&str, _>("body"))
                .map_err(|_| "STORAGE_ERROR".to_string())?;
            items.push(public_email_account(&body));
        }
        Ok(json!({
            "profileId": profile_id,
            "items": items,
            "onlineStatusKnown": false,
        }))
    }

    async fn save_email_account(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let pass_hash = payload
            .get("appPassword")
            .and_then(Value::as_str)
            .map(|s| sha256_hex(s.as_bytes()));
        let fingerprint = sha256_hex(
            json!([
                "email.account.save",
                profile_id,
                payload.get("accountId"),
                payload.get("label"),
                payload.get("address"),
                payload.get("imapHost"),
                payload.get("smtpHost"),
                pass_hash,
                payload.get("allowSend"),
                payload.get("enabled"),
            ])
            .to_string()
            .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let label = payload["label"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let address = payload["address"]
            .as_str()
            .map(str::trim)
            .filter(|s| valid_email(s))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let imap_host = payload["imapHost"]
            .as_str()
            .map(str::trim)
            .filter(|s| valid_host(s))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let smtp_host = payload["smtpHost"]
            .as_str()
            .map(str::trim)
            .filter(|s| valid_host(s))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;

        let account_id = payload
            .get("accountId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                format!(
                    "mail_{}",
                    &sha256_hex(format!("{profile_id}:{request_id}").as_bytes())[..16]
                )
            });
        if !safe_id(&account_id) {
            return Err("VALIDATION_ERROR".into());
        }

        let existing = sqlx::query(
            "SELECT revision, body FROM profile_email_accounts WHERE profile_id=? AND id=?",
        )
        .bind(profile_id)
        .bind(&account_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?;

        let prev_body = existing
            .as_ref()
            .and_then(|r| serde_json::from_str::<Value>(r.get::<&str, _>("body")).ok());
        let prev_imap_host = prev_body
            .as_ref()
            .and_then(|b| b["imapHost"].as_str())
            .unwrap_or("");
        let host_changed = existing.is_some() && prev_imap_host != imap_host;

        let revision = existing.as_ref().map(|r| r.get::<i64, _>("revision") + 1).unwrap_or(1);

        let mut has_credential = if host_changed {
            false
        } else {
            prev_body
                .as_ref()
                .and_then(|b| b["hasCredential"].as_bool())
                .unwrap_or(false)
        };
        let mut vault_cred_ref: Option<String> = if host_changed {
            None
        } else {
            prev_body
                .as_ref()
                .and_then(|b| b["vaultCredentialRef"].as_str())
                .map(ToString::to_string)
        };

        if let Some(secret_raw) = payload.get("appPassword").and_then(Value::as_str) {
            if !secret_raw.is_empty() {
                let cred_ref = format!(
                    "email_pass_{}_{}_r{}_{}",
                    &sha256_hex(profile_id.as_bytes())[..8],
                    account_id,
                    revision,
                    &sha256_hex(request_id.as_bytes())[..8]
                );
                let secret = Zeroizing::new(secret_raw.to_string());
                self.vault
                    .store(
                        email_scope(profile_id, &account_id, imap_host),
                        cred_ref.clone(),
                        secret.to_string(),
                    )
                    .await
                    .map_err(|_| "VAULT_ERROR".to_string())?;
                has_credential = true;
                vault_cred_ref = Some(cred_ref);
            }
        }

        let allow_send = payload
            .get("allowSend")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let enabled = payload
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let now = Utc::now().to_rfc3339();
        let body = json!({
            "schemaVersion": 1,
            "id": account_id,
            "profileId": profile_id,
            "revision": revision,
            "label": label,
            "address": address,
            "imapHost": imap_host,
            "smtpHost": smtp_host,
            "hasCredential": has_credential,
            "vaultCredentialRef": vault_cred_ref,
            "allowSend": allow_send,
            "enabled": enabled,
            "updatedAt": now,
        });

        if existing.is_some() {
            sqlx::query("UPDATE profile_email_accounts SET revision=?, body=? WHERE profile_id=? AND id=?")
                .bind(revision)
                .bind(body.to_string())
                .bind(profile_id)
                .bind(&account_id)
                .execute(&self.pool)
                .await
                .map_err(storage)?;
        } else {
            sqlx::query(
                "INSERT INTO profile_email_accounts(profile_id, id, revision, body) VALUES(?,?,?,?)",
            )
            .bind(profile_id)
            .bind(&account_id)
            .bind(revision)
            .bind(body.to_string())
            .execute(&self.pool)
            .await
            .map_err(storage)?;
        }

        let result = json!({
            "profileId": profile_id,
            "account": public_email_account(&body),
        });
        self.save_receipt(request_id, &fingerprint, &result).await?;
        Ok(result)
    }

    async fn delete_email_account(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let account_id = payload["accountId"]
            .as_str()
            .map(str::trim)
            .filter(|s| safe_id(s))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let fingerprint = sha256_hex(
            json!(["email.account.delete", profile_id, account_id])
                .to_string()
                .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let rows = sqlx::query("DELETE FROM profile_email_accounts WHERE profile_id=? AND id=?")
            .bind(profile_id)
            .bind(account_id)
            .execute(&self.pool)
            .await
            .map_err(storage)?
            .rows_affected();
        let result = json!({
            "profileId": profile_id,
            "accountId": account_id,
            "deleted": rows > 0,
        });
        self.save_receipt(request_id, &fingerprint, &result).await?;
        Ok(result)
    }

    async fn resolve_email_account(
        &self,
        profile_id: &str,
        account_id: Option<&str>,
        require_send: bool,
    ) -> Result<Value, String> {
        let rows = sqlx::query(
            "SELECT body FROM profile_email_accounts WHERE profile_id=? ORDER BY id ASC",
        )
        .bind(profile_id)
        .fetch_all(&self.pool)
        .await
        .map_err(storage)?;

        for row in rows {
            let body: Value =
                serde_json::from_str(row.get::<&str, _>("body")).map_err(|_| "STORAGE_ERROR")?;
            if let Some(wanted) = account_id {
                if body["id"].as_str() != Some(wanted) {
                    continue;
                }
            }
            if !body["enabled"].as_bool().unwrap_or(false) {
                if account_id.is_some() {
                    return Err("POLICY_DENIED".into());
                }
                continue;
            }
            if require_send && !body["allowSend"].as_bool().unwrap_or(false) {
                if account_id.is_some() {
                    return Err("POLICY_DENIED".into());
                }
                continue;
            }
            return Ok(body);
        }
        Err("NOT_FOUND".into())
    }

    async fn list_email_messages(
        &self,
        profile_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let filter_account = payload.get("accountId").and_then(Value::as_str);
        let rows = sqlx::query(
            "SELECT body FROM profile_email_messages WHERE profile_id=? ORDER BY rowid DESC LIMIT 200",
        )
        .bind(profile_id)
        .fetch_all(&self.pool)
        .await
        .map_err(storage)?;
        let mut items = Vec::new();
        for row in rows {
            let body: Value =
                serde_json::from_str(row.get::<&str, _>("body")).map_err(|_| "STORAGE_ERROR")?;
            if let Some(acc) = filter_account {
                if body["accountId"].as_str() != Some(acc) {
                    continue;
                }
            }
            items.push(body);
        }
        Ok(json!({
            "profileId": profile_id,
            "items": items,
        }))
    }

    async fn send_email_message(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let account_id_opt = payload
            .get("accountId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let to = payload["to"]
            .as_str()
            .map(str::trim)
            .filter(|s| valid_email(s))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let subject = payload["subject"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let body_text = payload["body"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let idempotency_key = payload
            .get("idempotencyKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let fingerprint = sha256_hex(
            json!([
                "email.message.send",
                profile_id,
                account_id_opt,
                to,
                subject,
                body_text,
                idempotency_key
            ])
            .to_string()
            .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;
        self.autonomous_outbound_fence(profile_id).await?;

        // Advisor shield blocks secret/private reflection leakage over external email.
        let shield_notes = scan_advisor_shield(&format!("{subject}\n{body_text}"));
        if !shield_notes.is_empty() {
            return Err("POLICY_DENIED".into());
        }

        let account = self
            .resolve_email_account(profile_id, account_id_opt, true)
            .await?;
        let account_id = account["id"]
            .as_str()
            .ok_or_else(|| "STORAGE_ERROR".to_string())?
            .to_string();
        let from_addr = account["address"]
            .as_str()
            .ok_or_else(|| "STORAGE_ERROR".to_string())?
            .to_string();
        let imap_host = account["imapHost"]
            .as_str()
            .ok_or_else(|| "STORAGE_ERROR".to_string())?
            .to_string();
        let smtp_host = account["smtpHost"]
            .as_str()
            .ok_or_else(|| "STORAGE_ERROR".to_string())?
            .to_string();
        let cred_ref = account["vaultCredentialRef"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "CREDENTIAL_REQUIRED".to_string())?
            .to_string();

        // Idempotency protection: never duplicate greetings/messages across restarts or retries
        // when a prior attempt is queued, accepted_by_service, or uncertain.
        if let Some(ikey) = idempotency_key {
            let existing_rows = sqlx::query(
                "SELECT body FROM profile_email_messages WHERE profile_id=? ORDER BY rowid DESC LIMIT 200",
            )
            .bind(profile_id)
            .fetch_all(&self.pool)
            .await
            .map_err(storage)?;
            for row in existing_rows {
                if let Ok(prev) = serde_json::from_str::<Value>(row.get::<&str, _>("body")) {
                    if prev["direction"].as_str() == Some("outbound")
                        && prev["idempotencyKey"].as_str() == Some(ikey)
                        && matches!(
                            prev["deliveryStatus"].as_str(),
                            Some("queued" | "accepted_by_service" | "uncertain")
                        )
                    {
                        let result = json!({
                            "profileId": profile_id,
                            "deduplicated": true,
                            "message": prev,
                        });
                        self.save_receipt(request_id, &fingerprint, &result).await?;
                        return Ok(result);
                    }
                }
            }
        }

        let password = Zeroizing::new(
            self.vault
                .secret(email_scope(profile_id, &account_id, &imap_host), cred_ref)
                .await
                .map_err(|_| "CREDENTIAL_REQUIRED".to_string())?,
        );

        let msg_id = format!(
            "em_{}_{}",
            Utc::now().timestamp_millis(),
            &sha256_hex(request_id.as_bytes())[..8]
        );
        let rfc_message_id = format!("<{msg_id}@aihome.local>");
        let now = Utc::now().to_rfc3339();

        // Step 1: Persist durably as `queued` BEFORE network I/O.
        let mut record = json!({
            "schemaVersion": 1,
            "id": msg_id,
            "profileId": profile_id,
            "accountId": account_id,
            "revision": 1,
            "direction": "outbound",
            "idempotencyKey": idempotency_key,
            "remoteMessageId": rfc_message_id,
            "fromAddress": from_addr,
            "peerAddress": to,
            "subject": subject,
            "body": body_text,
            "deliveryStatus": "queued",
            "statusDetail": "Queued locally before SMTP handoff",
            "shieldNotes": [],
            "createdAt": now,
            "updatedAt": now,
        });
        sqlx::query(
            "INSERT INTO profile_email_messages(profile_id, id, revision, body) VALUES(?,?,1,?)",
        )
        .bind(profile_id)
        .bind(&msg_id)
        .bind(record.to_string())
        .execute(&self.pool)
        .await
        .map_err(storage)?;

        // Step 2: Execute real SMTP handoff and record honest outcome.
        let outcome = crate::email_transport::smtp_send_real(
            &smtp_host,
            &from_addr,
            password.as_str(),
            &from_addr,
            to,
            subject,
            body_text,
            &rfc_message_id,
        )
        .await;

        let (status, detail) = match outcome {
            crate::email_transport::SmtpOutcome::AcceptedByService(msg) => {
                ("accepted_by_service", msg)
            }
            crate::email_transport::SmtpOutcome::Uncertain(msg) => ("uncertain", msg),
            crate::email_transport::SmtpOutcome::Failed(msg) => ("failed", msg),
        };
        let finished_at = Utc::now().to_rfc3339();
        record["revision"] = json!(2);
        record["deliveryStatus"] = json!(status);
        record["statusDetail"] = json!(detail);
        record["updatedAt"] = json!(finished_at);

        sqlx::query(
            "UPDATE profile_email_messages SET revision=2, body=? WHERE profile_id=? AND id=?",
        )
        .bind(record.to_string())
        .bind(profile_id)
        .bind(&msg_id)
        .execute(&self.pool)
        .await
        .map_err(storage)?;

        let result = json!({
            "profileId": profile_id,
            "deduplicated": false,
            "message": record,
        });
        self.save_receipt(request_id, &fingerprint, &result).await?;
        Ok(result)
    }

    async fn poll_email_messages(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let account_id_opt = payload
            .get("accountId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let max_messages = payload
            .get("maxMessages")
            .and_then(Value::as_u64)
            .unwrap_or(15)
            .clamp(1, 50) as usize;

        let fingerprint = sha256_hex(
            json!([
                "email.message.poll",
                profile_id,
                account_id_opt,
                max_messages
            ])
            .to_string()
            .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let account = self
            .resolve_email_account(profile_id, account_id_opt, false)
            .await?;
        let account_id = account["id"]
            .as_str()
            .ok_or_else(|| "STORAGE_ERROR".to_string())?
            .to_string();
        let address = account["address"]
            .as_str()
            .ok_or_else(|| "STORAGE_ERROR".to_string())?
            .to_string();
        let imap_host = account["imapHost"]
            .as_str()
            .ok_or_else(|| "STORAGE_ERROR".to_string())?
            .to_string();
        let cred_ref = account["vaultCredentialRef"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "CREDENTIAL_REQUIRED".to_string())?
            .to_string();

        let password = Zeroizing::new(
            self.vault
                .secret(email_scope(profile_id, &account_id, &imap_host), cred_ref)
                .await
                .map_err(|_| "CREDENTIAL_REQUIRED".to_string())?,
        );

        let fetched = crate::email_transport::imap_poll_real(
            &imap_host,
            &address,
            password.as_str(),
            max_messages,
        )
        .await
        .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;

        let mut new_items = Vec::new();
        for item in &fetched {
            let remote_id = if !item.remote_message_id.is_empty() {
                item.remote_message_id.clone()
            } else {
                format!(
                    "hash:{}",
                    sha256_hex(
                        format!("{}|{}|{}|{}", item.from, item.subject, item.date, item.body)
                            .as_bytes()
                    )
                )
            };
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
            // Read all historical identities within this account. The old 500-row
            // window allowed old mail to re-enter the queue after enough traffic.
            let duplicate: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM profile_email_messages WHERE profile_id=? AND json_extract(body,'$.accountId')=? AND json_extract(body,'$.remoteMessageId')=?",
            ).bind(profile_id).bind(&account_id).bind(&remote_id).fetch_one(&mut *tx).await.map_err(storage)?;
            if duplicate > 0 {
                tx.commit().await.map_err(storage)?;
                continue;
            }
            let shield_notes = scan_advisor_shield(&format!("{}\n{}", item.subject, item.body));
            let msg_id = format!("em_in_{}", sha256_hex(
                json!([profile_id, account_id, remote_id]).to_string().as_bytes(),
            ));
            let now = Utc::now().to_rfc3339();
            let record = json!({
                "schemaVersion": 1,
                "id": msg_id,
                "profileId": profile_id,
                "accountId": account_id,
                "revision": 1,
                "direction": "inbound",
                "idempotencyKey": null,
                "remoteMessageId": remote_id,
                "fromAddress": item.from,
                "peerAddress": item.from,
                "subject": item.subject,
                "body": item.body,
                "deliveryStatus": "received",
                "statusDetail": if item.date.is_empty() { "Received via IMAP".to_string() } else { format!("Received via IMAP ({})", item.date) },
                "shieldNotes": shield_notes,
                "createdAt": now,
                "updatedAt": now,
            });
            sqlx::query(
                "INSERT INTO profile_email_messages(profile_id, id, revision, body) VALUES(?,?,1,?)",
            ).bind(profile_id).bind(&msg_id).bind(record.to_string())
                .execute(&mut *tx).await.map_err(storage)?;
            crate::actor_queue::enqueue(
                &mut tx, profile_id, "email_message", "imap", &msg_id,
                &format!("New email: {}", item.subject).chars().take(200).collect::<String>(),
                &json!({"messageId":msg_id,"accountId":account_id,"from":item.from,
                    "subject":item.subject,"body":item.body,"untrustedExternalContent":true}),
            ).await.map_err(storage)?;
            tx.commit().await.map_err(storage)?;
            new_items.push(record);
        }

        let result = json!({
            "profileId": profile_id,
            "accountId": account_id,
            "fetchedCount": fetched.len(),
            "newCount": new_items.len(),
            "items": new_items,
        });
        self.save_receipt(request_id, &fingerprint, &result).await?;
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

fn public_passport(body: &Value) -> Value {
    json!({
        "profileId": body["profileId"],
        "revision": body["revision"],
        "did": body["did"],
        "label": body["label"],
        "algorithm": body["algorithm"],
        "publicKeySpkiBase64Url": body["publicKeySpkiBase64Url"],
        "publicKeyFingerprint": body["publicKeyFingerprint"],
        "createdAt": body["createdAt"],
    })
}

fn public_email_account(body: &Value) -> Value {
    json!({
        "id": body["id"],
        "revision": body["revision"],
        "label": body["label"],
        "address": body["address"],
        "imapHost": body["imapHost"],
        "smtpHost": body["smtpHost"],
        "hasCredential": body["hasCredential"],
        "lastReceiveAt": body["lastReceiveAt"],
        "lastReceiveStatus": body["lastReceiveStatus"],
        "lastReceiveError": body["lastReceiveError"],
        "allowSend": body["allowSend"],
        "enabled": body["enabled"],
        "updatedAt": body["updatedAt"],
    })
}

async fn check_receipt_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>, request_id: &str, fingerprint: &str,
) -> Result<Option<Value>, String> {
    let row = sqlx::query("SELECT fingerprint,response FROM receipts WHERE request_id=?")
        .bind(request_id).fetch_optional(&mut **tx).await.map_err(storage)?;
    let Some(row) = row else { return Ok(None) };
    if row.get::<&str,_>("fingerprint") != fingerprint { return Err("IDEMPOTENCY_CONFLICT".into()); }
    let envelope: Value = serde_json::from_str(row.get::<&str,_>("response")).map_err(|_| "STORAGE_ERROR")?;
    if envelope["ok"] != true { return Err("STORAGE_ERROR".into()); }
    Ok(Some(envelope["result"].clone()))
}
async fn save_receipt_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>, request_id: &str, fingerprint: &str, result: &Value,
) -> Result<(), String> {
    let envelope = json!({"contractVersion":1,"requestId":request_id,"ok":true,"result":result});
    sqlx::query("INSERT INTO receipts(request_id,fingerprint,response) VALUES(?,?,?)")
        .bind(request_id).bind(fingerprint).bind(envelope.to_string()).execute(&mut **tx)
        .await.map_err(storage)?;
    Ok(())
}

/// Receiving configured mail is house maintenance and does not call the model.
/// Each pass is independent of the resident's next wake or decision to rest.
pub(crate) async fn receive_configured_mail(
    pool: &SqlitePool, vault: Vault, notify: &std::sync::Arc<tokio::sync::Notify>,
) -> Result<(), String> {
    let accounts = sqlx::query(
        "SELECT a.profile_id,a.id FROM profile_email_accounts a JOIN profiles p ON p.id=a.profile_id          WHERE json_extract(a.body,'$.enabled')=1 AND json_extract(a.body,'$.hasCredential')=1          AND json_extract(p.body,'$.status')!='archived'          AND NOT EXISTS(SELECT 1 FROM profile_deletion_jobs d WHERE d.profile_id=a.profile_id)",
    ).fetch_all(pool).await.map_err(storage)?;
    for account in accounts {
        let profile: String = account.get("profile_id");
        let account_id: String = account.get("id");
        let service = ChannelsService::new(pool.clone(), vault.clone());
        let result = service.dispatch(&json!({
            "contractVersion":1,"requestId":uuid::Uuid::new_v4().to_string(),
            "command":"email.message.poll","profileId":profile,
            "payload":{"accountId":account_id,"maxMessages":50}
        })).await;
        // A failed check is a durable account status, not a fictional new mail.
        let status = match &result { Ok(_) => "checked", Err(_) => "failed" };
        let code = result.as_ref().err().cloned();
        sqlx::query("UPDATE profile_email_accounts SET body=json_set(body,'$.lastReceiveAt',?,'$.lastReceiveStatus',?,'$.lastReceiveError',?) WHERE profile_id=? AND id=?")
            .bind(Utc::now().to_rfc3339()).bind(status).bind(code)
            .bind(&profile).bind(&account_id).execute(pool).await.map_err(storage)?;
        if result.as_ref().is_ok_and(|v| v["newCount"].as_u64().unwrap_or(0)>0) {
            notify.notify_one();
        }
    }
    Ok(())
}
