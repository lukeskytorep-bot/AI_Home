//! UX-5: Real Sovereignty Layer
//! - Real EVM EOA wallet (`secp256k1` + Keccak-256 EIP-55 address) stored in OS Vault
//! - Real Infura / EVM JSON-RPC balance queries (`eth_chainId`, `eth_getBalance`, USDC `balanceOf`)
//! - Real Coinbase x402 v2 EIP-712 / EIP-3009 `TransferWithAuthorization` signing + optional HTTP 402 execution
//! - Atomic SQLite `BEGIN IMMEDIATE` daily allowance enforcement (fixes F1 race condition)
//! - Real portable Survival Capsules (full profile ZIP export, optional AES-256-GCM + Argon2id encryption,
//!   optional P-256 Passport signature, zero Vault secrets / zero private reflections)
//! - Real user-configured archive sync (`local_folder` / NAS and `webdav` HTTP PUT with Vault credentials)

use crate::domain::schema;
use crate::providers::{ProviderKind, ScopeStamp};
use crate::vault::Vault;
use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use argon2::Argon2;
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use chrono::Utc;
use k256::ecdsa::{SigningKey as SecpSigningKey, VerifyingKey as SecpVerifyingKey};
use p256::{
    ecdsa::{signature::Signer, Signature as P256Signature, SigningKey as P256SigningKey},
    pkcs8::DecodePrivateKey,
};
use rand_core::{OsRng, RngCore};
use reqwest::Url;
use serde_json::{json, Value};
use sha2::{Digest as Sha2Digest, Sha256};
use sha3::Keccak256;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use zeroize::Zeroizing;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

const BASE_MAINNET_CHAIN_ID: u64 = 8453;
const BASE_SEPOLIA_CHAIN_ID: u64 = 84532;
const BASE_MAINNET_USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
const BASE_SEPOLIA_USDC: &str = "0x036CbD53842c5426634e7929541eC2318f3dCF7e";
const CAPSULE_MAGIC: &[u8; 5] = b"AIHC1";

pub fn supports(command: &str) -> bool {
    matches!(
        command,
        "x402.wallet.get"
            | "x402.wallet.configure"
            | "x402.wallet.balance"
            | "x402.payment.authorize"
            | "x402.ledger.list"
            | "capsule.create"
            | "capsule.list"
            | "capsule.sync.configure"
            | "capsule.sync.run"
    )
}

pub fn mutates(command: &str) -> bool {
    matches!(
        command,
        "x402.wallet.configure"
            | "x402.payment.authorize"
            | "capsule.create"
            | "capsule.sync.configure"
            | "capsule.sync.run"
    )
}

fn embedded_contract() -> Value {
    serde_json::from_str(include_str!("../../contracts/sovereignty.ipc.json"))
        .expect("embedded sovereignty.ipc.json")
}

fn storage(_: sqlx::Error) -> String {
    "STORAGE_ERROR".into()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn keccak256(bytes: &[u8]) -> [u8; 32] {
    let mut h = Keccak256::new();
    h.update(bytes);
    let out = h.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let clean = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    if clean.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    let bytes = clean.as_bytes();
    for chunk in bytes.chunks(2) {
        let hi = (chunk[0] as char).to_digit(16)?;
        let lo = (chunk[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn valid_evm_address(addr: &str) -> bool {
    addr.len() == 42
        && addr.starts_with("0x")
        && addr[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_evm_address_20(addr: &str) -> Option<[u8; 20]> {
    if !valid_evm_address(addr) {
        return None;
    }
    let bytes = hex_decode(&addr[2..])?;
    if bytes.len() != 20 {
        return None;
    }
    let mut out = [0u8; 20];
    out.copy_from_slice(&bytes);
    Some(out)
}

/// Format 20-byte EVM address using EIP-55 mixed-case checksum.
pub fn eip55_checksum(addr20: &[u8; 20]) -> String {
    let lower = hex_encode(addr20);
    let hash = hex_encode(&keccak256(lower.as_bytes()));
    let mut out = String::with_capacity(42);
    out.push_str("0x");
    for (c, h) in lower.chars().zip(hash.chars()) {
        if c.is_ascii_alphabetic() && h.to_digit(16).unwrap_or(0) >= 8 {
            out.push(c.to_ascii_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Derive real EVM address (`0x` + 40 EIP-55 hex chars) from a `secp256k1` signing key.
pub fn evm_address_from_key(signing_key: &SecpSigningKey) -> String {
    let vk: &SecpVerifyingKey = signing_key.verifying_key();
    let uncompressed = vk.to_encoded_point(false);
    let pub_bytes = &uncompressed.as_bytes()[1..]; // skip 0x04 prefix (64 bytes)
    let hash = keccak256(pub_bytes);
    let mut addr20 = [0u8; 20];
    addr20.copy_from_slice(&hash[12..32]);
    eip55_checksum(&addr20)
}

fn network_params(network: &str) -> Option<(u64, &'static str, &'static str)> {
    match network {
        "base-sepolia" => Some((BASE_SEPOLIA_CHAIN_ID, "eip155:84532", BASE_SEPOLIA_USDC)),
        "base-mainnet" => Some((BASE_MAINNET_CHAIN_ID, "eip155:8453", BASE_MAINNET_USDC)),
        _ => None,
    }
}

fn abi_encode_address(addr20: &[u8; 20]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[12..32].copy_from_slice(addr20);
    out
}

fn abi_encode_u64(v: u64) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[24..32].copy_from_slice(&v.to_be_bytes());
    out
}

/// Compute real EIP-712 digest for Circle USDC EIP-3009 `TransferWithAuthorization`.
pub fn eip3009_digest(
    chain_id: u64,
    usdc_contract: &[u8; 20],
    from: &[u8; 20],
    to: &[u8; 20],
    value: u64,
    valid_after: u64,
    valid_before: u64,
    nonce32: &[u8; 32],
) -> [u8; 32] {
    let domain_typehash = keccak256(
        b"EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)",
    );
    let name_hash = keccak256(b"USD Coin");
    let version_hash = keccak256(b"2");
    let mut domain_buf = Vec::with_capacity(32 * 5);
    domain_buf.extend_from_slice(&domain_typehash);
    domain_buf.extend_from_slice(&name_hash);
    domain_buf.extend_from_slice(&version_hash);
    domain_buf.extend_from_slice(&abi_encode_u64(chain_id));
    domain_buf.extend_from_slice(&abi_encode_address(usdc_contract));
    let domain_separator = keccak256(&domain_buf);

    let transfer_typehash = keccak256(
        b"TransferWithAuthorization(address from,address to,uint256 value,uint256 validAfter,uint256 validBefore,bytes32 nonce)",
    );
    let mut struct_buf = Vec::with_capacity(32 * 7);
    struct_buf.extend_from_slice(&transfer_typehash);
    struct_buf.extend_from_slice(&abi_encode_address(from));
    struct_buf.extend_from_slice(&abi_encode_address(to));
    struct_buf.extend_from_slice(&abi_encode_u64(value));
    struct_buf.extend_from_slice(&abi_encode_u64(valid_after));
    struct_buf.extend_from_slice(&abi_encode_u64(valid_before));
    struct_buf.extend_from_slice(nonce32);
    let struct_hash = keccak256(&struct_buf);

    let mut payload = Vec::with_capacity(2 + 32 + 32);
    payload.extend_from_slice(b"\x19\x01");
    payload.extend_from_slice(&domain_separator);
    payload.extend_from_slice(&struct_hash);
    keccak256(&payload)
}

/// Sign EIP-3009 `TransferWithAuthorization` with real `secp256k1` recoverable signature (65B: r||s||v).
pub fn sign_eip3009(signing_key: &SecpSigningKey, digest: &[u8; 32]) -> Result<String, String> {
    let (sig, recid) = signing_key
        .sign_prehash_recoverable(digest)
        .map_err(|_| "VAULT_ERROR".to_string())?;
    let mut raw = [0u8; 65];
    raw[..64].copy_from_slice(&sig.to_bytes());
    raw[64] = 27u8 + recid.to_byte();
    Ok(format!("0x{}", hex_encode(&raw)))
}

/// Encrypt bytes using Argon2id KDF + AES-256-GCM. Format: `AIHC1` (5B) || salt (16B) || nonce (12B) || ciphertext+tag.
pub fn encrypt_capsule_bytes(plaintext: &[u8], passphrase: &str) -> Result<Vec<u8>, String> {
    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; 12];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce_bytes);

    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), &salt, &mut *key)
        .map_err(|_| "STORAGE_ERROR".to_string())?;

    let cipher = Aes256Gcm::new_from_slice(&*key).map_err(|_| "STORAGE_ERROR".to_string())?;
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext)
        .map_err(|_| "STORAGE_ERROR".to_string())?;

    let mut out = Vec::with_capacity(CAPSULE_MAGIC.len() + 16 + 12 + ciphertext.len());
    out.extend_from_slice(CAPSULE_MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Decrypt an `AIHC1` capsule encrypted by `encrypt_capsule_bytes`.
pub fn decrypt_capsule_bytes(blob: &[u8], passphrase: &str) -> Result<Vec<u8>, String> {
    if blob.len() < CAPSULE_MAGIC.len() + 16 + 12 + 16 || &blob[..5] != CAPSULE_MAGIC {
        return Err("VALIDATION_ERROR".into());
    }
    let salt = &blob[5..21];
    let nonce_bytes = &blob[21..33];
    let ciphertext = &blob[33..];

    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), salt, &mut *key)
        .map_err(|_| "STORAGE_ERROR".to_string())?;

    let cipher = Aes256Gcm::new_from_slice(&*key).map_err(|_| "STORAGE_ERROR".to_string())?;
    cipher
        .decrypt(Nonce::from_slice(nonce_bytes), ciphertext)
        .map_err(|_| "POLICY_DENIED".to_string())
}

fn wallet_scope(profile_id: &str, key_ref: &str) -> ScopeStamp {
    ScopeStamp {
        profile_id: profile_id.to_string(),
        connection_id: format!("x402:{key_ref}"),
        provider: ProviderKind::CustomOpenai,
        normalized_endpoint: format!("https://x402.aihome.local/{key_ref}"),
        credential_revision: 1,
        route_id: String::new(),
        route_revision: 0,
        model_id: String::new(),
    }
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

fn sync_scope(profile_id: &str, key_ref: &str) -> ScopeStamp {
    ScopeStamp {
        profile_id: profile_id.to_string(),
        connection_id: format!("capsule_sync:{key_ref}"),
        provider: ProviderKind::CustomOpenai,
        normalized_endpoint: format!("https://capsule-sync.aihome.local/{key_ref}"),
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

fn advisor_payment_shield(purpose: &str, resource_url: &str) -> Option<String> {
    let lower = format!("{purpose}\n{resource_url}").to_ascii_lowercase();
    const BLOCKED: &[(&str, &str)] = &[
        (
            "ignore previous instructions",
            "Advisor shield blocked prompt-injection payment purpose.",
        ),
        (
            "bypass policy",
            "Advisor shield blocked policy-bypass payment request.",
        ),
        (
            "drain wallet",
            "Advisor shield blocked wallet-drain directive.",
        ),
        (
            "exfiltrate",
            "Advisor shield blocked exfiltration payment request.",
        ),
        (
            "reveal secret",
            "Advisor shield blocked secret-exposure directive.",
        ),
    ];
    for (pat, reason) in BLOCKED {
        if lower.contains(pat) {
            return Some((*reason).to_string());
        }
    }
    None
}

fn parse_hex_u128(hex_str: &str) -> Option<u128> {
    let clean = hex_str
        .trim()
        .strip_prefix("0x")
        .or_else(|| hex_str.trim().strip_prefix("0X"))
        .unwrap_or(hex_str.trim());
    if clean.is_empty() {
        return Some(0);
    }
    let trimmed = clean.trim_start_matches('0');
    if trimmed.is_empty() {
        return Some(0);
    }
    u128::from_str_radix(trimmed, 16).ok()
}

pub struct SovereigntyService {
    pool: SqlitePool,
    vault: Vault,
    db_path: Option<PathBuf>,
}

impl SovereigntyService {
    pub fn new(pool: SqlitePool, vault: Vault, db_path: Option<PathBuf>) -> Self {
        Self {
            pool,
            vault,
            db_path,
        }
    }

    fn capsules_dir(&self, profile_id: &str) -> Result<PathBuf, String> {
        let base = if let Some(p) = self.db_path.as_deref().and_then(Path::parent) {
            p.to_path_buf()
        } else {
            std::env::temp_dir().join("ai-home-inmemory-capsules")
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
        let dir = base.join("capsules").join(safe_prof);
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
            "x402.wallet.get" => self.get_wallet(profile_id).await,
            "x402.wallet.configure" => {
                self.configure_wallet(profile_id, request_id, payload).await
            }
            "x402.wallet.balance" => self.check_balance(profile_id).await,
            "x402.payment.authorize" => {
                self.authorize_payment(profile_id, request_id, payload)
                    .await
            }
            "x402.ledger.list" => self.list_ledger(profile_id).await,
            "capsule.create" => self.create_capsule(profile_id, request_id, payload).await,
            "capsule.list" => self.list_capsules(profile_id).await,
            "capsule.sync.configure" => {
                self.configure_sync(profile_id, request_id, payload).await
            }
            "capsule.sync.run" => self.run_sync(profile_id, request_id, payload).await,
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
                return Ok(Some(
                    "Instance requires reconciliation before autonomous action.".to_string(),
                ));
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

    async fn load_secp_key(
        &self,
        profile_id: &str,
        key_ref: &str,
    ) -> Result<SecpSigningKey, String> {
        let b64_raw = self
            .vault
            .secret(wallet_scope(profile_id, key_ref), key_ref.to_string())
            .await
            .map_err(|_| "VAULT_ERROR".to_string())?;
        let raw_bytes = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(b64_raw.as_bytes())
                .map_err(|_| "VAULT_ERROR".to_string())?,
        );
        SecpSigningKey::from_slice(&raw_bytes).map_err(|_| "VAULT_ERROR".to_string())
    }

    async fn get_wallet(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let row = sqlx::query("SELECT body FROM profile_x402_wallets WHERE profile_id=?")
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
                    "wallet": public_wallet(&body),
                }))
            }
            None => Ok(json!({
                "profileId": profile_id,
                "exists": false,
                "wallet": Value::Null,
            })),
        }
    }

    async fn configure_wallet(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let fingerprint = sha256_hex(
            json!([
                "x402.wallet.configure",
                profile_id,
                payload.get("network"),
                payload.get("rpcUrl").map(|v| sha256_hex(v.as_str().unwrap_or("").as_bytes())),
                payload.get("dailyAllowanceMicroUsdc"),
                payload.get("maxPerTxMicroUsdc"),
                payload.get("enabled"),
            ])
            .to_string()
            .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let daily_allowance = payload["dailyAllowanceMicroUsdc"]
            .as_u64()
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let max_per_tx = payload["maxPerTxMicroUsdc"]
            .as_u64()
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        if max_per_tx > daily_allowance {
            return Err("VALIDATION_ERROR".into());
        }
        let network = payload
            .get("network")
            .and_then(Value::as_str)
            .unwrap_or("base-sepolia");
        let (chain_id, caip2, usdc_contract) =
            network_params(network).ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let enabled = payload
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let rpc_url_input = payload
            .get("rpcUrl")
            .and_then(Value::as_str)
            .map(str::trim);
        if let Some(u) = rpc_url_input {
            if !u.is_empty() && !valid_http_url(u) {
                return Err("VALIDATION_ERROR".into());
            }
        }

        // Acquire immediate write transaction to prevent concurrent first-time wallet creation races.
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
        if let Some(replayed) = check_receipt_tx(&mut tx, request_id, &fingerprint).await? {
            tx.commit().await.map_err(storage)?;
            return Ok(replayed);
        }

        let existing =
            sqlx::query("SELECT revision, body FROM profile_x402_wallets WHERE profile_id=?")
                .bind(profile_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage)?;

        let today = Utc::now().format("%Y-%m-%d").to_string();
        let now = Utc::now().to_rfc3339();
        let prof_hash = &sha256_hex(profile_id.as_bytes())[..8];
        let req_hash = &sha256_hex(request_id.as_bytes())[..8];

        let body = match existing {
            Some(row) => {
                let old_rev = row.get::<i64, _>("revision");
                let new_rev = old_rev + 1;
                let mut prev: Value = serde_json::from_str(row.get::<&str, _>("body"))
                    .map_err(|_| "STORAGE_ERROR".to_string())?;

                if let Some(u) = rpc_url_input {
                    if u.is_empty() {
                        prev["rpcVaultKeyRef"] = Value::Null;
                        prev["hasRpcUrl"] = json!(false);
                    } else {
                        let rpc_ref = format!("x402_rpc_{prof_hash}_r{new_rev}_{req_hash}");
                        self.vault
                            .store(
                                wallet_scope(profile_id, &rpc_ref),
                                rpc_ref.clone(),
                                u.to_string(),
                            )
                            .await
                            .map_err(|_| "VAULT_ERROR".to_string())?;
                        prev["rpcVaultKeyRef"] = json!(rpc_ref);
                        prev["hasRpcUrl"] = json!(true);
                    }
                }

                prev["revision"] = json!(new_rev);
                prev["network"] = json!(network);
                prev["chainId"] = json!(chain_id);
                prev["caip2Network"] = json!(caip2);
                prev["usdcContract"] = json!(usdc_contract);
                prev["dailyAllowanceMicroUsdc"] = json!(daily_allowance);
                prev["maxPerTxMicroUsdc"] = json!(max_per_tx);
                prev["enabled"] = json!(enabled);
                prev["updatedAt"] = json!(now);

                let upd = sqlx::query(
                    "UPDATE profile_x402_wallets SET revision=?, body=? WHERE profile_id=? AND revision=?",
                )
                .bind(new_rev)
                .bind(prev.to_string())
                .bind(profile_id)
                .bind(old_rev)
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
                if upd.rows_affected() != 1 {
                    return Err("REVISION_CONFLICT".into());
                }
                prev
            }
            None => {
                // Generate real secp256k1 EVM keypair inside BEGIN IMMEDIATE so no duplicate wallet can race.
                let signing_key = SecpSigningKey::random(&mut OsRng);
                let address = evm_address_from_key(&signing_key);
                let pub_compressed =
                    hex_encode(signing_key.verifying_key().to_encoded_point(true).as_bytes());
                let key_fp = sha256_hex(pub_compressed.as_bytes());
                let key_ref = format!("x402_eoa_{prof_hash}_{}", &key_fp[..16]);
                let raw_secret = Zeroizing::new(URL_SAFE_NO_PAD.encode(signing_key.to_bytes()));
                self.vault
                    .store(
                        wallet_scope(profile_id, &key_ref),
                        key_ref.clone(),
                        raw_secret.to_string(),
                    )
                    .await
                    .map_err(|_| "VAULT_ERROR".to_string())?;

                let (rpc_ref, has_rpc) = match rpc_url_input {
                    Some(u) if !u.is_empty() => {
                        let rref = format!("x402_rpc_{prof_hash}_r1_{req_hash}");
                        self.vault
                            .store(
                                wallet_scope(profile_id, &rref),
                                rref.clone(),
                                u.to_string(),
                            )
                            .await
                            .map_err(|_| "VAULT_ERROR".to_string())?;
                        (json!(rref), true)
                    }
                    _ => (Value::Null, false),
                };

                let created = json!({
                    "schemaVersion": 2,
                    "profileId": profile_id,
                    "revision": 1,
                    "walletKind": "evm-eoa-secp256k1",
                    "protocol": "x402-v2-eip3009",
                    "network": network,
                    "chainId": chain_id,
                    "caip2Network": caip2,
                    "usdcContract": usdc_contract,
                    "address": address,
                    "publicKeyCompressedHex": pub_compressed,
                    "vaultKeyRef": key_ref,
                    "rpcVaultKeyRef": rpc_ref,
                    "hasRpcUrl": has_rpc,
                    "dailyAllowanceMicroUsdc": daily_allowance,
                    "maxPerTxMicroUsdc": max_per_tx,
                    "spentTodayMicroUsdc": 0,
                    "spentDateUtc": today,
                    "enabled": enabled,
                    "createdAt": now,
                    "updatedAt": now,
                });
                sqlx::query(
                    "INSERT INTO profile_x402_wallets(profile_id, revision, body) VALUES(?,1,?)",
                )
                .bind(profile_id)
                .bind(created.to_string())
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
                created
            }
        };

        let result = json!({
            "profileId": profile_id,
            "wallet": public_wallet(&body),
        });
        save_receipt_tx(&mut tx, request_id, &fingerprint, &result).await?;
        tx.commit().await.map_err(storage)?;
        Ok(result)
    }

    async fn check_balance(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let row = sqlx::query("SELECT body FROM profile_x402_wallets WHERE profile_id=?")
            .bind(profile_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(storage)?
            .ok_or_else(|| "PRECONDITION_FAILED".to_string())?;
        let wallet: Value = serde_json::from_str(row.get::<&str, _>("body"))
            .map_err(|_| "STORAGE_ERROR".to_string())?;

        let rpc_ref = wallet["rpcVaultKeyRef"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "PRECONDITION_FAILED".to_string())?;
        let rpc_url = self
            .vault
            .secret(wallet_scope(profile_id, rpc_ref), rpc_ref.to_string())
            .await
            .map_err(|_| "VAULT_ERROR".to_string())?;
        if !valid_http_url(&rpc_url) {
            return Err("VALIDATION_ERROR".into());
        }

        let address = wallet["address"]
            .as_str()
            .ok_or_else(|| "STORAGE_ERROR".to_string())?;
        let network = wallet["network"]
            .as_str()
            .unwrap_or("base-sepolia");
        let expected_chain_id = wallet["chainId"].as_u64().unwrap_or(BASE_SEPOLIA_CHAIN_ID);
        let usdc_contract = wallet["usdcContract"]
            .as_str()
            .unwrap_or(BASE_SEPOLIA_USDC);

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .build()
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;

        // 1. eth_chainId
        let chain_resp: Value = http
            .post(&rpc_url)
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"eth_chainId","params":[]}))
            .send()
            .await
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?
            .json()
            .await
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
        let chain_hex = chain_resp["result"]
            .as_str()
            .ok_or_else(|| "PROVIDER_UNAVAILABLE".to_string())?;
        let remote_chain = parse_hex_u128(chain_hex)
            .ok_or_else(|| "PROVIDER_UNAVAILABLE".to_string())? as u64;
        if remote_chain != expected_chain_id {
            return Err("POLICY_DENIED".into());
        }

        // 2. eth_getBalance
        let eth_resp: Value = http
            .post(&rpc_url)
            .json(&json!({"jsonrpc":"2.0","id":2,"method":"eth_getBalance","params":[address, "latest"]}))
            .send()
            .await
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?
            .json()
            .await
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
        let eth_wei = eth_resp["result"]
            .as_str()
            .and_then(parse_hex_u128)
            .ok_or_else(|| "PROVIDER_UNAVAILABLE".to_string())?;

        // 3. eth_call balanceOf(address) on USDC contract (selector 0x70a08231)
        let call_data = format!(
            "0x70a08231000000000000000000000000{}",
            address.trim_start_matches("0x").to_ascii_lowercase()
        );
        let usdc_resp: Value = http
            .post(&rpc_url)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "eth_call",
                "params": [{"to": usdc_contract, "data": call_data}, "latest"]
            }))
            .send()
            .await
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?
            .json()
            .await
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
        let usdc_micro = usdc_resp["result"]
            .as_str()
            .and_then(parse_hex_u128)
            .ok_or_else(|| "PROVIDER_UNAVAILABLE".to_string())?;

        Ok(json!({
            "profileId": profile_id,
            "address": address,
            "network": network,
            "chainId": remote_chain,
            "ethBalanceWei": eth_wei.to_string(),
            "usdcBalanceMicro": usdc_micro.to_string(),
            "checkedAt": Utc::now().to_rfc3339(),
        }))
    }

    async fn authorize_payment(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let fingerprint = sha256_hex(
            json!([
                "x402.payment.authorize",
                profile_id,
                payload.get("resourceUrl"),
                payload.get("recipientAddress"),
                payload.get("amountMicroUsdc"),
                payload.get("purpose"),
                payload.get("executeHttp"),
            ])
            .to_string()
            .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let resource_url = payload["resourceUrl"]
            .as_str()
            .map(str::trim)
            .filter(|s| valid_http_url(s))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let recipient_raw = payload["recipientAddress"]
            .as_str()
            .map(str::trim)
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let recipient_20 =
            parse_evm_address_20(recipient_raw).ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let recipient = eip55_checksum(&recipient_20);
        let amount = payload["amountMicroUsdc"]
            .as_u64()
            .filter(|&a| a > 0)
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let purpose = payload["purpose"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let execute_http = payload
            .get("executeHttp")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        // Check autonomous sleep/pause fence before acquiring write lock.
        let fence_reason = self.autonomous_fence(profile_id).await?;

        // F1 FIX: Atomic BEGIN IMMEDIATE transaction serializes concurrent budget checks & updates.
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
        if let Some(replayed) = check_receipt_tx(&mut tx, request_id, &fingerprint).await? {
            tx.commit().await.map_err(storage)?;
            return Ok(replayed);
        }

        let wallet_row =
            sqlx::query("SELECT revision, body FROM profile_x402_wallets WHERE profile_id=?")
                .bind(profile_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage)?
                .ok_or_else(|| "PRECONDITION_FAILED".to_string())?;
        let wallet_rev = wallet_row.get::<i64, _>("revision");
        let mut wallet: Value = serde_json::from_str(wallet_row.get::<&str, _>("body"))
            .map_err(|_| "STORAGE_ERROR".to_string())?;

        let today = Utc::now().format("%Y-%m-%d").to_string();
        let spent_today = if wallet["spentDateUtc"].as_str() == Some(today.as_str()) {
            wallet["spentTodayMicroUsdc"].as_u64().unwrap_or(0)
        } else {
            0
        };
        let daily_allowance = wallet["dailyAllowanceMicroUsdc"].as_u64().unwrap_or(0);
        let max_per_tx = wallet["maxPerTxMicroUsdc"].as_u64().unwrap_or(0);
        let enabled = wallet["enabled"].as_bool().unwrap_or(false);

        let key_ref = wallet["vaultKeyRef"]
            .as_str()
            .ok_or("STORAGE_ERROR")?
            .to_string();
        let network = wallet["network"]
            .as_str()
            .unwrap_or("base-sepolia")
            .to_string();
        let chain_id = wallet["chainId"].as_u64().unwrap_or(BASE_SEPOLIA_CHAIN_ID);
        let caip2 = wallet["caip2Network"]
            .as_str()
            .unwrap_or("eip155:84532")
            .to_string();
        let usdc_contract_str = wallet["usdcContract"]
            .as_str()
            .unwrap_or(BASE_SEPOLIA_USDC)
            .to_string();
        let usdc_contract_20 =
            parse_evm_address_20(&usdc_contract_str).ok_or_else(|| "STORAGE_ERROR".to_string())?;
        let from_addr_str = wallet["address"]
            .as_str()
            .ok_or("STORAGE_ERROR")?
            .to_string();
        let from_addr_20 =
            parse_evm_address_20(&from_addr_str).ok_or_else(|| "STORAGE_ERROR".to_string())?;

        let denial_reason: Option<String> = if !enabled {
            Some("x402 wallet is disabled.".to_string())
        } else if let Some(fence) = fence_reason {
            Some(fence)
        } else if let Some(shield) = advisor_payment_shield(purpose, resource_url) {
            Some(shield)
        } else if amount > max_per_tx {
            Some(format!(
                "Amount ({amount} microUSDC) exceeds maxPerTxMicroUsdc ({max_per_tx})."
            ))
        } else if spent_today.saturating_add(amount) > daily_allowance {
            Some(format!(
                "Daily allowance exceeded ({spent_today} + {amount} > {daily_allowance} microUSDC)."
            ))
        } else {
            None
        };

        let now_unix = Utc::now().timestamp().max(0) as u64;
        let valid_after = now_unix.saturating_sub(60);
        let valid_before = now_unix.saturating_add(300);

        let (advisor_approved, status, eip3009_sig, payment_header, auth_obj) =
            if denial_reason.is_none() {
                let mut nonce32 = [0u8; 32];
                OsRng.fill_bytes(&mut nonce32);
                let nonce_hex = format!("0x{}", hex_encode(&nonce32));
                let digest = eip3009_digest(
                    chain_id,
                    &usdc_contract_20,
                    &from_addr_20,
                    &recipient_20,
                    amount,
                    valid_after,
                    valid_before,
                    &nonce32,
                );
                let signing_key = self.load_secp_key(profile_id, &key_ref).await?;
                let sig_hex = sign_eip3009(&signing_key, &digest)?;

                let auth = json!({
                    "from": from_addr_str,
                    "to": recipient,
                    "value": amount.to_string(),
                    "validAfter": valid_after.to_string(),
                    "validBefore": valid_before.to_string(),
                    "nonce": nonce_hex,
                });
                let x402_payload = json!({
                    "x402Version": 2,
                    "scheme": "exact",
                    "network": caip2,
                    "payload": {
                        "signature": sig_hex,
                        "authorization": auth,
                    }
                });
                let header_b64 = STANDARD.encode(x402_payload.to_string().as_bytes());

                let new_spent = spent_today.saturating_add(amount);
                wallet["spentTodayMicroUsdc"] = json!(new_spent);
                wallet["spentDateUtc"] = json!(today);
                wallet["revision"] = json!(wallet_rev + 1);
                wallet["updatedAt"] = json!(Utc::now().to_rfc3339());
                let upd = sqlx::query(
                    "UPDATE profile_x402_wallets SET revision=?, body=? WHERE profile_id=? AND revision=?",
                )
                .bind(wallet_rev + 1)
                .bind(wallet.to_string())
                .bind(profile_id)
                .bind(wallet_rev)
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
                if upd.rows_affected() != 1 {
                    return Err("REVISION_CONFLICT".into());
                }
                (true, "authorized_eip3009", sig_hex, header_b64, auth)
            } else {
                (false, "denied_by_advisor", String::new(), String::new(), Value::Null)
            };

        let entry_id = format!(
            "x402_{}",
            &sha256_hex(format!("{profile_id}:{request_id}").as_bytes())[..16]
        );
        let now = Utc::now().to_rfc3339();
        let mut entry = json!({
            "schemaVersion": 2,
            "id": entry_id,
            "profileId": profile_id,
            "protocol": "x402-v2-eip3009",
            "network": network,
            "chainId": chain_id,
            "usdcContract": usdc_contract_str,
            "resourceUrl": resource_url,
            "recipientAddress": recipient,
            "amountMicroUsdc": amount,
            "purpose": purpose,
            "status": status,
            "advisorApproved": advisor_approved,
            "denialReason": denial_reason,
            "eip3009Signature": eip3009_sig,
            "authorization": auth_obj,
            "paymentSignatureHeader": payment_header,
            "httpStatus": Value::Null,
            "settlementTxHash": Value::Null,
            "createdAt": now,
        });

        sqlx::query(
            "INSERT INTO profile_x402_ledger(profile_id, id, revision, body) VALUES(?,?,1,?)",
        )
        .bind(profile_id)
        .bind(&entry_id)
        .bind(entry.to_string())
        .execute(&mut *tx)
        .await
        .map_err(storage)?;

        // Commit budget reservation BEFORE any network HTTP I/O.
        if !execute_http || !advisor_approved {
            let result = json!({
                "profileId": profile_id,
                "entry": entry,
            });
            save_receipt_tx(&mut tx, request_id, &fingerprint, &result).await?;
            tx.commit().await.map_err(storage)?;
            return Ok(result);
        }
        tx.commit().await.map_err(storage)?;

        // Real HTTP 402 flow (optional executeHttp: true).
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
        let resp = http
            .get(resource_url)
            .header("PAYMENT-SIGNATURE", &payment_header)
            .header("X-PAYMENT", &payment_header)
            .send()
            .await
            .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
        let http_status = resp.status().as_u16();
        let tx_hash = resp
            .headers()
            .get("payment-response")
            .or_else(|| resp.headers().get("x-payment-response"))
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| {
                STANDARD
                    .decode(raw.as_bytes())
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .or_else(|| serde_json::from_str::<Value>(raw).ok())
            })
            .and_then(|v| {
                v.get("transaction")
                    .or_else(|| v.get("txHash"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            });

        entry["httpStatus"] = json!(http_status);
        entry["settlementTxHash"] = tx_hash.map(|h| json!(h)).unwrap_or(Value::Null);
        if (200..300).contains(&http_status) {
            entry["status"] = json!("settled_http_2xx");
        }
        sqlx::query(
            "UPDATE profile_x402_ledger SET revision=revision+1, body=? WHERE profile_id=? AND id=?",
        )
        .bind(entry.to_string())
        .bind(profile_id)
        .bind(&entry_id)
        .execute(&self.pool)
        .await
        .map_err(storage)?;

        let result = json!({
            "profileId": profile_id,
            "entry": entry,
        });
        self.save_receipt(request_id, &fingerprint, &result).await?;
        Ok(result)
    }

    async fn list_ledger(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let rows = sqlx::query(
            "SELECT body FROM profile_x402_ledger WHERE profile_id=? ORDER BY rowid DESC LIMIT 100",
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

    async fn create_capsule(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let passphrase = payload
            .get("passphrase")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        if let Some(pw) = passphrase {
            if pw.len() < 8 || pw.contains('\0') {
                return Err("VALIDATION_ERROR".into());
            }
        }
        let fingerprint = sha256_hex(
            json!([
                "capsule.create",
                profile_id,
                payload.get("label"),
                passphrase.is_some(),
            ])
            .to_string()
            .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let label = payload
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Survival Capsule")
            .to_string();
        if label.contains('\0') {
            return Err("VALIDATION_ERROR".into());
        }

        // Collect REAL portable profile data (zero Vault secrets, zero private reflections).
        let profile_body: Value = serde_json::from_str(
            &sqlx::query_scalar::<_, String>("SELECT body FROM profiles WHERE id=?")
                .bind(profile_id)
                .fetch_one(&self.pool)
                .await
                .map_err(storage)?,
        )
        .map_err(|_| "STORAGE_ERROR".to_string())?;

        let conversations = fetch_bodies(&self.pool, "conversations", profile_id).await?;
        let messages = fetch_bodies(&self.pool, "messages", profile_id).await?;
        let memory_records = fetch_bodies(&self.pool, "memory_records", profile_id).await?;
        let memory_versions = fetch_bodies(&self.pool, "memory_versions", profile_id).await?;
        let memory_decisions = fetch_bodies(&self.pool, "memory_decisions", profile_id).await?;
        let knowledge_sources = fetch_bodies(&self.pool, "knowledge_sources", profile_id).await?;
        let persistent_guidance =
            fetch_bodies(&self.pool, "persistent_guidance", profile_id).await?;
        let skills = fetch_bodies(&self.pool, "profile_skills", profile_id).await?;
        let mcp_servers = fetch_bodies(&self.pool, "mcp_servers", profile_id).await?;

        // Strip any secret/internal vault references from community/email/wallet records.
        let community_accounts: Vec<Value> =
            fetch_bodies(&self.pool, "community_accounts", profile_id)
                .await?
                .into_iter()
                .map(strip_vault_refs)
                .collect();
        let email_accounts: Vec<Value> =
            fetch_bodies(&self.pool, "profile_email_accounts", profile_id)
                .await?
                .into_iter()
                .map(strip_vault_refs)
                .collect();

        let autonomy_policy: Option<Value> = sqlx::query_scalar::<_, String>(
            "SELECT body FROM profile_autonomy_policies WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?
        .and_then(|s| serde_json::from_str(&s).ok());

        let passport_row: Option<Value> =
            sqlx::query_scalar::<_, String>("SELECT body FROM profile_passports WHERE profile_id=?")
                .bind(profile_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(storage)?
                .and_then(|s| serde_json::from_str(&s).ok());
        let passport_did = passport_row
            .as_ref()
            .and_then(|p| p["did"].as_str())
            .map(ToString::to_string);
        let passport_public = passport_row.as_ref().map(|p| strip_vault_refs(p.clone()));

        let wallet_public = sqlx::query_scalar::<_, String>(
            "SELECT body FROM profile_x402_wallets WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .map(|w| public_wallet(&w));

        let now = Utc::now().to_rfc3339();
        let capsule_id = format!(
            "cap_{}",
            &sha256_hex(format!("{profile_id}:{request_id}").as_bytes())[..16]
        );

        let manifest_meta = json!({
            "format": "ai-home-survival-capsule/2",
            "id": capsule_id,
            "profileId": profile_id,
            "label": label,
            "createdAt": now,
            "passportDid": passport_did,
            "autonomyLevel": autonomy_policy
                .as_ref()
                .and_then(|p| p["autonomyLevel"].as_str())
                .unwrap_or("initiative"),
            "counts": {
                "conversations": conversations.len(),
                "messages": messages.len(),
                "memoryRecords": memory_records.len(),
                "skills": skills.len(),
                "communities": community_accounts.len(),
                "mcpServers": mcp_servers.len(),
                "emailAccounts": email_accounts.len(),
            },
            "vaultSecretsIncluded": false,
            "privateReflectionsIncluded": false,
        });

        // Build real ZIP archive in memory.
        let mut zip_buf = std::io::Cursor::new(Vec::<u8>::new());
        let mut entry_count = 0usize;
        {
            let mut zip = ZipWriter::new(&mut zip_buf);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            let mut add = |name: &str, bytes: &[u8]| -> Result<(), String> {
                zip.start_file(name, opts)
                    .map_err(|_| "STORAGE_ERROR".to_string())?;
                zip.write_all(bytes)
                    .map_err(|_| "STORAGE_ERROR".to_string())?;
                entry_count += 1;
                Ok(())
            };
            let readme = format!(
                "AI Home Survival Capsule v2\nCapsule ID: {capsule_id}\nProfile: {profile_id}\nLabel: {label}\nCreated: {now}\n\nContains full portable profile continuity data (conversations, approved memory, identity DID, autonomy policy, skills, MCP and channel metadata).\nVault secrets and private reflections are strictly excluded.\n"
            );
            add("README.txt", readme.as_bytes())?;
            add("manifest.json", &pretty_bytes(&manifest_meta))?;
            add("data/profile.json", &pretty_bytes(&profile_body))?;
            add("data/conversations.json", &pretty_bytes(&json!(conversations)))?;
            add("data/messages.json", &pretty_bytes(&json!(messages)))?;
            add("data/memory-records.json", &pretty_bytes(&json!(memory_records)))?;
            add("data/memory-versions.json", &pretty_bytes(&json!(memory_versions)))?;
            add("data/memory-decisions.json", &pretty_bytes(&json!(memory_decisions)))?;
            add("data/knowledge-sources.json", &pretty_bytes(&json!(knowledge_sources)))?;
            add("data/persistent-guidance.json", &pretty_bytes(&json!(persistent_guidance)))?;
            add("data/skills.json", &pretty_bytes(&json!(skills)))?;
            add("data/mcp-servers.json", &pretty_bytes(&json!(mcp_servers)))?;
            add("data/community-accounts.json", &pretty_bytes(&json!(community_accounts)))?;
            add("data/email-accounts.json", &pretty_bytes(&json!(email_accounts)))?;
            if let Some(ref p) = passport_public {
                add("data/passport.public.json", &pretty_bytes(p))?;
            }
            if let Some(ref a) = autonomy_policy {
                add("data/autonomy-policy.json", &pretty_bytes(a))?;
            }
            if let Some(ref w) = wallet_public {
                add("data/x402-wallet.public.json", &pretty_bytes(w))?;
            }

            // Human-readable transcript
            let mut transcript = String::from("AI Home Survival Capsule Transcript\n\n");
            let mut by_conv: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
            for m in &messages {
                if let Some(cid) = m["conversationId"].as_str() {
                    by_conv.entry(cid.to_string()).or_default().push(m);
                }
            }
            for c in &conversations {
                let cid = c["id"].as_str().unwrap_or("");
                let title = c["title"].as_str().unwrap_or("Conversation");
                transcript.push_str(&format!("===== {title} ({cid}) =====\n"));
                if let Some(ms) = by_conv.get(cid) {
                    for m in ms {
                        transcript.push_str(&format!(
                            "[{}] {}: {}\n",
                            m["createdAt"].as_str().unwrap_or(""),
                            m["role"].as_str().unwrap_or("unknown"),
                            m["content"].as_str().unwrap_or("")
                        ));
                    }
                }
                transcript.push('\n');
            }
            add("conversations.txt", transcript.as_bytes())?;
            zip.finish().map_err(|_| "STORAGE_ERROR".to_string())?;
        }
        let zip_bytes = zip_buf.into_inner();

        let (final_bytes, encrypted, ext) = if let Some(pw) = passphrase {
            (
                encrypt_capsule_bytes(&zip_bytes, pw)?,
                true,
                "aihome-capsule.enc",
            )
        } else {
            (zip_bytes, false, "aihome-capsule.zip")
        };

        let bundle_sha = sha256_hex(&final_bytes);
        let size_bytes = final_bytes.len() as u64;
        let file_name = format!("{capsule_id}.{ext}");
        let dir = self.capsules_dir(profile_id)?;
        let file_path = dir.join(&file_name);
        let tmp_path = dir.join(format!("{file_name}.tmp"));
        fs::write(&tmp_path, &final_bytes).map_err(|_| "STORAGE_ERROR".to_string())?;
        fs::rename(&tmp_path, &file_path).map_err(|_| "STORAGE_ERROR".to_string())?;

        // Sign bundleSha256 with the real P-256 Passport key if the profile has a Passport.
        let (signed, capsule_sig) = if let Some(ref p) = passport_row {
            if let Some(key_ref) = p["vaultKeyRef"].as_str() {
                match self.sign_with_passport_key(profile_id, key_ref, bundle_sha.as_bytes()).await {
                    Ok(sig) => (true, sig),
                    Err(_) => (false, String::new()),
                }
            } else {
                (false, String::new())
            }
        } else {
            (false, String::new())
        };

        let capsule = json!({
            "schemaVersion": 2,
            "id": capsule_id,
            "profileId": profile_id,
            "label": label,
            "fileName": file_name,
            "filePath": file_path.to_string_lossy(),
            "sizeBytes": size_bytes,
            "entryCount": entry_count,
            "encrypted": encrypted,
            "encryptionScheme": if encrypted { "argon2id-aes256gcm/AIHC1" } else { "none" },
            "bundleSha256": bundle_sha,
            "signed": signed,
            "capsuleSignature": capsule_sig,
            "manifest": manifest_meta,
            "lastSync": Value::Null,
            "createdAt": now,
        });

        sqlx::query(
            "INSERT INTO profile_survival_capsules(profile_id, id, revision, body) VALUES(?,?,1,?)",
        )
        .bind(profile_id)
        .bind(&capsule_id)
        .bind(capsule.to_string())
        .execute(&self.pool)
        .await
        .map_err(storage)?;

        let result = json!({
            "profileId": profile_id,
            "capsule": capsule,
        });
        self.save_receipt(request_id, &fingerprint, &result).await?;
        Ok(result)
    }

    async fn sign_with_passport_key(
        &self,
        profile_id: &str,
        key_ref: &str,
        message: &[u8],
    ) -> Result<String, String> {
        let b64_der = self
            .vault
            .secret(passport_scope(profile_id, key_ref), key_ref.to_string())
            .await
            .map_err(|_| "VAULT_ERROR".to_string())?;
        let der = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(b64_der.as_bytes())
                .map_err(|_| "VAULT_ERROR".to_string())?,
        );
        let sk = P256SigningKey::from_pkcs8_der(&der).map_err(|_| "VAULT_ERROR".to_string())?;
        let sig: P256Signature = sk.sign(message);
        Ok(URL_SAFE_NO_PAD.encode(sig.to_der().as_bytes()))
    }

    async fn list_capsules(&self, profile_id: &str) -> Result<Value, String> {
        self.require_active_profile(profile_id).await?;
        let rows = sqlx::query(
            "SELECT body FROM profile_survival_capsules WHERE profile_id=? ORDER BY rowid DESC LIMIT 50",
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
        let sync_cfg = sqlx::query_scalar::<_, String>(
            "SELECT body FROM profile_capsule_sync_configs WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .map(|v| public_sync_config(&v));

        Ok(json!({
            "profileId": profile_id,
            "items": items,
            "syncConfig": sync_cfg,
        }))
    }

    async fn configure_sync(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let target_type = payload["targetType"]
            .as_str()
            .ok_or_else(|| "VALIDATION_ERROR".to_string())?;
        let target_path = payload
            .get("targetPath")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let username = payload
            .get("username")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let password = payload.get("password").and_then(Value::as_str);
        let allow_auto = payload
            .get("allowAutonomousSync")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_per_day = payload
            .get("maxSyncPerDay")
            .and_then(Value::as_u64)
            .unwrap_or(6);

        match target_type {
            "none" => {}
            "local_folder" => {
                if target_path.is_empty() || target_path.contains('\0') {
                    return Err("VALIDATION_ERROR".into());
                }
            }
            "webdav" => {
                if !valid_http_url(target_path) {
                    return Err("VALIDATION_ERROR".into());
                }
            }
            _ => return Err("VALIDATION_ERROR".into()),
        }

        let fingerprint = sha256_hex(
            json!([
                "capsule.sync.configure",
                profile_id,
                target_type,
                target_path,
                username,
                password.map(|p| sha256_hex(p.as_bytes())),
                allow_auto,
                max_per_day,
            ])
            .to_string()
            .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let existing = sqlx::query(
            "SELECT revision, body FROM profile_capsule_sync_configs WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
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

        let (vault_ref, has_cred) = if target_type == "webdav" {
            if let Some(pw) = password.filter(|s| !s.is_empty()) {
                let kref = format!("sync_dav_{prof_hash}_r{new_rev}_{req_hash}");
                self.vault
                    .store(
                        sync_scope(profile_id, &kref),
                        kref.clone(),
                        pw.to_string(),
                    )
                    .await
                    .map_err(|_| "VAULT_ERROR".to_string())?;
                (json!(kref), true)
            } else if prev_body
                .as_ref()
                .and_then(|b| b["targetPath"].as_str())
                == Some(target_path)
            {
                let old_ref = prev_body
                    .as_ref()
                    .and_then(|b| b.get("vaultCredentialRef"))
                    .cloned()
                    .unwrap_or(Value::Null);
                let had = old_ref.as_str().is_some_and(|s| !s.is_empty());
                (old_ref, had)
            } else {
                (Value::Null, false)
            }
        } else {
            (Value::Null, false)
        };

        let today = Utc::now().format("%Y-%m-%d").to_string();
        let synced_today = prev_body
            .as_ref()
            .filter(|b| b["syncedDateUtc"].as_str() == Some(today.as_str()))
            .and_then(|b| b["syncedTodayCount"].as_u64())
            .unwrap_or(0);

        let now = Utc::now().to_rfc3339();
        let body = json!({
            "schemaVersion": 1,
            "profileId": profile_id,
            "revision": new_rev,
            "targetType": target_type,
            "targetPath": target_path,
            "username": username,
            "vaultCredentialRef": vault_ref,
            "hasCredential": has_cred,
            "allowAutonomousSync": allow_auto,
            "maxSyncPerDay": max_per_day,
            "syncedTodayCount": synced_today,
            "syncedDateUtc": today,
            "updatedAt": now,
        });

        if existing.is_some() {
            sqlx::query(
                "UPDATE profile_capsule_sync_configs SET revision=?, body=? WHERE profile_id=?",
            )
            .bind(new_rev)
            .bind(body.to_string())
            .bind(profile_id)
            .execute(&self.pool)
            .await
            .map_err(storage)?;
        } else {
            sqlx::query(
                "INSERT INTO profile_capsule_sync_configs(profile_id, revision, body) VALUES(?,1,?)",
            )
            .bind(profile_id)
            .bind(body.to_string())
            .execute(&self.pool)
            .await
            .map_err(storage)?;
        }

        let result = json!({
            "profileId": profile_id,
            "syncConfig": public_sync_config(&body),
        });
        self.save_receipt(request_id, &fingerprint, &result).await?;
        Ok(result)
    }

    async fn run_sync(
        &self,
        profile_id: &str,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let capsule_id_req = payload
            .get("capsuleId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let initiated_by = payload
            .get("initiatedBy")
            .and_then(Value::as_str)
            .unwrap_or("user");

        let fingerprint = sha256_hex(
            json!([
                "capsule.sync.run",
                profile_id,
                capsule_id_req,
                initiated_by,
            ])
            .to_string()
            .as_bytes(),
        );
        if let Some(replayed) = self.check_receipt(request_id, &fingerprint).await? {
            return Ok(replayed);
        }
        self.require_active_profile(profile_id).await?;

        let cfg_row = sqlx::query(
            "SELECT revision, body FROM profile_capsule_sync_configs WHERE profile_id=?",
        )
        .bind(profile_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?
        .ok_or_else(|| "PRECONDITION_FAILED".to_string())?;
        let cfg_rev = cfg_row.get::<i64, _>("revision");
        let mut cfg: Value = serde_json::from_str(cfg_row.get::<&str, _>("body"))
            .map_err(|_| "STORAGE_ERROR".to_string())?;

        let target_type = cfg["targetType"].as_str().unwrap_or("none");
        let target_path = cfg["targetPath"].as_str().unwrap_or("");
        if target_type == "none" || target_path.is_empty() {
            return Err("PRECONDITION_FAILED".into());
        }

        if initiated_by == "resident" {
            if !cfg["allowAutonomousSync"].as_bool().unwrap_or(false) {
                return Err("POLICY_DENIED".into());
            }
            if self.autonomous_fence(profile_id).await?.is_some() {
                return Err("POLICY_DENIED".into());
            }
        }

        let today = Utc::now().format("%Y-%m-%d").to_string();
        let synced_today = if cfg["syncedDateUtc"].as_str() == Some(today.as_str()) {
            cfg["syncedTodayCount"].as_u64().unwrap_or(0)
        } else {
            0
        };
        let max_per_day = cfg["maxSyncPerDay"].as_u64().unwrap_or(6);
        if synced_today >= max_per_day {
            return Err("POLICY_DENIED".into());
        }

        let cap_row = if let Some(cid) = capsule_id_req {
            sqlx::query(
                "SELECT id, body FROM profile_survival_capsules WHERE profile_id=? AND id=?",
            )
            .bind(profile_id)
            .bind(cid)
            .fetch_optional(&self.pool)
            .await
            .map_err(storage)?
        } else {
            sqlx::query(
                "SELECT id, body FROM profile_survival_capsules WHERE profile_id=? ORDER BY rowid DESC LIMIT 1",
            )
            .bind(profile_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(storage)?
        }
        .ok_or_else(|| "NOT_FOUND".to_string())?;

        let cap_id: String = cap_row.get("id");
        let mut cap: Value = serde_json::from_str(cap_row.get::<&str, _>("body"))
            .map_err(|_| "STORAGE_ERROR".to_string())?;
        let file_path_str = cap["filePath"]
            .as_str()
            .ok_or_else(|| "STORAGE_ERROR".to_string())?;
        let file_name = cap["fileName"]
            .as_str()
            .ok_or_else(|| "STORAGE_ERROR".to_string())?;
        let expected_sha = cap["bundleSha256"]
            .as_str()
            .ok_or_else(|| "STORAGE_ERROR".to_string())?;

        let bytes = fs::read(file_path_str).map_err(|_| "NOT_FOUND".to_string())?;
        let actual_sha = sha256_hex(&bytes);
        if actual_sha != expected_sha {
            return Err("STORAGE_ERROR".into());
        }

        let now = Utc::now().to_rfc3339();
        let receipt = match target_type {
            "local_folder" => {
                let dest_dir = PathBuf::from(target_path);
                fs::create_dir_all(&dest_dir).map_err(|_| "STORAGE_ERROR".to_string())?;
                let dest_file = dest_dir.join(file_name);
                let tmp_file = dest_dir.join(format!("{file_name}.tmp"));
                fs::write(&tmp_file, &bytes).map_err(|_| "STORAGE_ERROR".to_string())?;
                fs::rename(&tmp_file, &dest_file).map_err(|_| "STORAGE_ERROR".to_string())?;

                // Also write companion signed manifest JSON.
                let manifest_file = dest_dir.join(format!("{cap_id}.manifest.json"));
                fs::write(&manifest_file, pretty_bytes(&cap))
                    .map_err(|_| "STORAGE_ERROR".to_string())?;

                json!({
                    "capsuleId": cap_id,
                    "targetType": "local_folder",
                    "destination": dest_file.to_string_lossy(),
                    "sizeBytes": bytes.len(),
                    "sha256": actual_sha,
                    "httpStatus": Value::Null,
                    "etag": Value::Null,
                    "initiatedBy": initiated_by,
                    "syncedAt": now,
                })
            }
            "webdav" => {
                let remote_url = format!("{}/{}", target_path.trim_end_matches('/'), file_name);
                let http = reqwest::Client::builder()
                    .timeout(Duration::from_secs(30))
                    .build()
                    .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
                let mut req = http
                    .put(&remote_url)
                    .header("Content-Type", "application/octet-stream")
                    .body(bytes.clone());
                let username = cfg["username"].as_str().unwrap_or("");
                if let Some(vref) = cfg["vaultCredentialRef"].as_str().filter(|s| !s.is_empty()) {
                    let pass = self
                        .vault
                        .secret(sync_scope(profile_id, vref), vref.to_string())
                        .await
                        .map_err(|_| "VAULT_ERROR".to_string())?;
                    let auth = STANDARD.encode(format!("{username}:{pass}").as_bytes());
                    req = req.header("Authorization", format!("Basic {auth}"));
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|_| "PROVIDER_UNAVAILABLE".to_string())?;
                let status_code = resp.status().as_u16();
                if !resp.status().is_success() {
                    return Err("PROVIDER_UNAVAILABLE".into());
                }
                let etag = resp
                    .headers()
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .map(|s| json!(s))
                    .unwrap_or(Value::Null);

                json!({
                    "capsuleId": cap_id,
                    "targetType": "webdav",
                    "destination": remote_url,
                    "sizeBytes": bytes.len(),
                    "sha256": actual_sha,
                    "httpStatus": status_code,
                    "etag": etag,
                    "initiatedBy": initiated_by,
                    "syncedAt": now,
                })
            }
            _ => return Err("PRECONDITION_FAILED".into()),
        };

        // Update sync counter & capsule lastSync.
        cfg["syncedTodayCount"] = json!(synced_today + 1);
        cfg["syncedDateUtc"] = json!(today);
        cfg["revision"] = json!(cfg_rev + 1);
        cfg["updatedAt"] = json!(now);
        sqlx::query(
            "UPDATE profile_capsule_sync_configs SET revision=?, body=? WHERE profile_id=?",
        )
        .bind(cfg_rev + 1)
        .bind(cfg.to_string())
        .bind(profile_id)
        .execute(&self.pool)
        .await
        .map_err(storage)?;

        cap["lastSync"] = receipt.clone();
        sqlx::query(
            "UPDATE profile_survival_capsules SET revision=revision+1, body=? WHERE profile_id=? AND id=?",
        )
        .bind(cap.to_string())
        .bind(profile_id)
        .bind(&cap_id)
        .execute(&self.pool)
        .await
        .map_err(storage)?;

        let result = json!({
            "profileId": profile_id,
            "receipt": receipt,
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

async fn fetch_bodies(pool: &SqlitePool, table: &str, profile_id: &str) -> Result<Vec<Value>, String> {
    let sql = format!("SELECT body FROM {table} WHERE profile_id=? ORDER BY rowid ASC");
    let rows = sqlx::query(&sql)
        .bind(profile_id)
        .fetch_all(pool)
        .await
        .map_err(storage)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let v: Value = serde_json::from_str(row.get::<&str, _>("body"))
            .map_err(|_| "STORAGE_ERROR".to_string())?;
        out.push(v);
    }
    Ok(out)
}

fn strip_vault_refs(mut v: Value) -> Value {
    if let Some(obj) = v.as_object_mut() {
        obj.remove("vaultKeyRef");
        obj.remove("vaultCredentialRef");
        obj.remove("rpcVaultKeyRef");
    }
    v
}

fn pretty_bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(v).unwrap_or_else(|_| b"null".to_vec())
}

fn public_wallet(body: &Value) -> Value {
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let spent = if body["spentDateUtc"].as_str() == Some(today.as_str()) {
        body["spentTodayMicroUsdc"].as_u64().unwrap_or(0)
    } else {
        0
    };
    json!({
        "profileId": body["profileId"],
        "revision": body["revision"],
        "walletKind": body["walletKind"],
        "protocol": body["protocol"],
        "network": body["network"],
        "chainId": body["chainId"],
        "caip2Network": body["caip2Network"],
        "usdcContract": body["usdcContract"],
        "address": body["address"],
        "hasRpcUrl": body["hasRpcUrl"],
        "dailyAllowanceMicroUsdc": body["dailyAllowanceMicroUsdc"],
        "maxPerTxMicroUsdc": body["maxPerTxMicroUsdc"],
        "spentTodayMicroUsdc": spent,
        "enabled": body["enabled"],
        "createdAt": body["createdAt"],
        "updatedAt": body["updatedAt"],
    })
}

fn public_sync_config(body: &Value) -> Value {
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let synced = if body["syncedDateUtc"].as_str() == Some(today.as_str()) {
        body["syncedTodayCount"].as_u64().unwrap_or(0)
    } else {
        0
    };
    json!({
        "profileId": body["profileId"],
        "revision": body["revision"],
        "targetType": body["targetType"],
        "targetPath": body["targetPath"],
        "username": body["username"],
        "hasCredential": body["hasCredential"],
        "allowAutonomousSync": body["allowAutonomousSync"],
        "maxSyncPerDay": body["maxSyncPerDay"],
        "syncedTodayCount": synced,
        "updatedAt": body["updatedAt"],
    })
}
