//! SQLite versions are authoritative. Desk files are repairable projections.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use std::{fs, io::Write, path::Path};
type Tx<'a> = Transaction<'a, Sqlite>;
fn storage(_: sqlx::Error) -> String {
    "STORAGE_ERROR".into()
}
pub(crate) fn valid(name: &str) -> bool {
    let s = name.trim();
    !s.is_empty()
        && s.len() <= 120
        && s != "."
        && s != ".."
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b' '))
}

pub(crate) fn decoded(raw: &str, id: &str) -> Result<Value, String> {
    let body: Value = serde_json::from_str(raw).map_err(|_| "STORAGE_ERROR")?;
    let data = &body["data"];
    let name = data["fileName"]
        .as_str()
        .filter(|n| valid(n))
        .ok_or("STORAGE_ERROR")?;
    let content = data["content"].as_str().ok_or("STORAGE_ERROR")?;
    if content.len() > 262144
        || data["sha256"] != format!("{:x}", Sha256::digest(content.as_bytes()))
    {
        return Err("STORAGE_ERROR".into());
    }
    Ok(
        json!({"fileName":name,"content":content,"sha256":data["sha256"],"sourceId":format!("note-version:{id}"),"updatedAt":body["createdAt"]}),
    )
}
pub(crate) async fn current(
    tx: &mut Tx<'_>,
    pid: &str,
    name: &str,
) -> Result<Option<Value>, String> {
    if !valid(name) {
        return Err("VALIDATION_ERROR".into());
    }
    let row=sqlx::query("SELECT id,body FROM profile_actor_inbox WHERE profile_id=? AND event_kind='desk_note_version' AND status='acknowledged' AND json_extract(body,'$.data.fileName')=? ORDER BY rowid DESC LIMIT 1")
        .bind(pid).bind(name).fetch_optional(&mut **tx).await.map_err(storage)?;
    row.map(|r| decoded(r.get("body"), r.get("id"))).transpose()
}
pub(crate) async fn latest(tx: &mut Tx<'_>, pid: &str) -> Result<Vec<Value>, String> {
    let rows=sqlx::query("SELECT v.id,v.body FROM profile_actor_inbox v WHERE v.profile_id=? AND v.event_kind='desk_note_version' AND v.status='acknowledged' AND NOT EXISTS(SELECT 1 FROM profile_actor_inbox n WHERE n.profile_id=v.profile_id AND n.event_kind='desk_note_version' AND n.status='acknowledged' AND json_extract(n.body,'$.data.fileName')=json_extract(v.body,'$.data.fileName') AND n.rowid>v.rowid) ORDER BY v.rowid LIMIT 10001")
        .bind(pid).fetch_all(&mut **tx).await.map_err(storage)?;
    if rows.len() > 10000 {
        return Err("CONTEXT_BUDGET_EXCEEDED".into());
    }
    rows.into_iter()
        .map(|r| decoded(r.get("body"), r.get("id")))
        .collect()
}
fn safe_dir(dir: &Path) -> Result<(), String> {
    for path in [dir.parent().ok_or("STORAGE_ERROR")?, dir] {
        match fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_symlink() || !m.is_dir() => {
                return Err("POLICY_DENIED".into())
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(path).map_err(|_| "STORAGE_ERROR")?
            }
            Err(_) => return Err("STORAGE_ERROR".into()),
        }
    }
    Ok(())
}
pub(crate) fn legacy(dir: &Path, name: &str) -> Result<Option<String>, String> {
    if !valid(name) {
        return Err("VALIDATION_ERROR".into());
    }
    for p in [dir.parent().ok_or("STORAGE_ERROR")?, dir] {
        match fs::symlink_metadata(p) {
            Ok(m) if m.file_type().is_symlink() || !m.is_dir() => {
                return Err("POLICY_DENIED".into())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("STORAGE_ERROR".into()),
            _ => {}
        }
    }
    let path = dir.join(name);
    let meta = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("STORAGE_ERROR".into()),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("POLICY_DENIED".into());
    }
    if meta.len() > 262144 {
        return Err("CONTEXT_BUDGET_EXCEEDED".into());
    }
    fs::read_to_string(path)
        .map(Some)
        .map_err(|_| "STORAGE_ERROR".into())
}
pub(crate) async fn import_legacy(
    tx: &mut Tx<'_>,
    pid: &str,
    dir: &Path,
    name: &str,
) -> Result<(), String> {
    if current(tx, pid, name).await?.is_some() {
        return Ok(());
    }
    if let Some(content) = legacy(dir, name)? {
        let sha = format!("{:x}", Sha256::digest(content.as_bytes()));
        let event = crate::actor_queue::enqueue(
            tx,
            pid,
            "desk_note_version",
            "desk_import",
            &format!("{name}:{sha}"),
            "Imported existing Desk note",
            &json!({"fileName":name,"content":content,"sha256":sha,"legacyImported":true}),
        )
        .await
        .map_err(storage)?;
        sqlx::query("UPDATE profile_actor_inbox SET status='acknowledged',body=json_set(body,'$.status','acknowledged') WHERE profile_id=? AND id=?")
            .bind(pid).bind(event).execute(&mut **tx).await.map_err(storage)?;
    }
    Ok(())
}
fn project(dir: &Path, version: &Value) -> Result<(), String> {
    safe_dir(dir)?;
    let name = version["fileName"]
        .as_str()
        .filter(|n| valid(n))
        .ok_or("STORAGE_ERROR")?;
    let target = dir.join(name);
    let content = version["content"].as_str().ok_or("STORAGE_ERROR")?;
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("POLICY_DENIED".into());
        }
    }
    if fs::read(&target)
        .ok()
        .is_some_and(|b| b == content.as_bytes())
    {
        return Ok(());
    }
    let staging = dir.join(".desk-projection");
    match fs::symlink_metadata(&staging) {
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => return Err("POLICY_DENIED".into()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(&staging).map_err(|_| "STORAGE_ERROR")?
        }
        Err(_) => return Err("STORAGE_ERROR".into()),
    }
    let tmp = staging.join(uuid::Uuid::new_v4().to_string());
    let result = (|| {
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)
            .map_err(|_| "STORAGE_ERROR")?;
        f.write_all(content.as_bytes())
            .map_err(|_| "STORAGE_ERROR")?;
        f.sync_all().map_err(|_| "STORAGE_ERROR")?;
        drop(f);
        fs::rename(&tmp, &target).map_err(|_| "STORAGE_ERROR".to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
pub(crate) async fn reconcile_profile(
    pool: &SqlitePool,
    pid: &str,
    dir: &Path,
) -> Result<(), String> {
    // Serialize projection with new version commits; an older writer cannot project over a newer version.
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)?;
    for note in latest(&mut tx, pid).await? {
        project(dir, &note)?;
    }
    tx.commit().await.map_err(storage)
}
pub(crate) async fn reconcile_all(pool: &SqlitePool, db: &Path) -> Result<(), String> {
    let profiles:Vec<String>=sqlx::query_scalar("SELECT DISTINCT v.profile_id FROM profile_actor_inbox v JOIN profiles p ON p.id=v.profile_id WHERE v.event_kind='desk_note_version' AND NOT EXISTS(SELECT 1 FROM profile_deletion_jobs d WHERE d.profile_id=v.profile_id)")
        .fetch_all(pool).await.map_err(storage)?;
    let base = db.parent().ok_or("STORAGE_ERROR")?.join("home_desk");
    for pid in profiles {
        if !pid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err("POLICY_DENIED".into());
        }
        reconcile_profile(pool, &pid, &base.join(&pid)).await?;
    }
    Ok(())
}
pub(crate) async fn read(
    pool: &SqlitePool,
    pid: &str,
    dir: &Path,
    name: &str,
) -> Result<String, String> {
    let mut tx = pool.begin().await.map_err(storage)?;
    let note = current(&mut tx, pid, name).await?;
    tx.commit().await.map_err(storage)?;
    if let Some(note) = note {
        return Ok(note["content"].as_str().ok_or("STORAGE_ERROR")?.into());
    }
    legacy(dir, name)?.ok_or_else(|| "NOT_FOUND".into())
}
