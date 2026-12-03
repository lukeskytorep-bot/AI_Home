use serde_json::{json,Value};
use sqlx::{sqlite::{SqliteConnectOptions,SqlitePoolOptions},Row,SqlitePool};
use std::path::{Path,PathBuf};
use crate::domain::schema;
pub const CURRENT_SCHEMA:i64=22;
pub struct Store {pub pool:SqlitePool,path:Option<PathBuf>}
impl Store {
    pub async fn open(path:&Path)->Result<Self,sqlx::Error>{
        let owner=crate::app_ownership::acquire(path,false)?;
        if path.parent().is_some_and(crate::app_ownership::pending){return Err(sqlx::Error::Protocol("native Community restore pending; resume maintenance before opening Store".into()))}
        let options=SqliteConnectOptions::new().filename(path).create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal).busy_timeout(std::time::Duration::from_secs(5));
        Self::connect(options,Some(path.to_path_buf()),Some(owner)).await
    }
    pub async fn memory()->Result<Self,sqlx::Error>{Self::connect(SqliteConnectOptions::new().in_memory(true),None,None).await}
    async fn connect(options:SqliteConnectOptions,path:Option<PathBuf>,owner:Option<std::sync::Arc<crate::app_ownership::Owner>>)->Result<Self,sqlx::Error>{
        // Pool options retain this closure while any clone of the pool exists.
        // Dropping Store alone must not release ownership of a cloned pool.
        let options_pool=SqlitePoolOptions::new().max_connections(1).after_connect(move|_,_|{
            let owner=owner.clone();Box::pin(async move{let _owner=owner;Ok(())})
        });
        let pool=options_pool.connect_with(options).await?;
        let mut tx=pool.begin().await?;
        let version:i64=sqlx::query_scalar("PRAGMA user_version").fetch_one(&mut *tx).await?;
        if version>CURRENT_SCHEMA{return Err(sqlx::Error::Protocol("unsupported storage version".into()))}
        sqlx::query("CREATE TABLE IF NOT EXISTS preferences (id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL, body TEXT NOT NULL)").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS receipts (request_id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, response TEXT NOT NULL)").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS app_events (sequence INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL)").execute(&mut *tx).await?;
        let d:Value=serde_json::from_str(include_str!("../../contracts/defaults.json")).unwrap();
        sqlx::query("INSERT OR IGNORE INTO preferences(id,revision,body) VALUES(1,1,?)").bind(d["appPreferences"].to_string()).execute(&mut *tx).await?;
        for statement in [
            "CREATE TABLE IF NOT EXISTS chat_vision_policies (profile_id TEXT NOT NULL, route_id TEXT NOT NULL, route_revision INTEGER NOT NULL, revision INTEGER NOT NULL, scope TEXT NOT NULL, support TEXT NOT NULL, PRIMARY KEY(profile_id,route_id), FOREIGN KEY(profile_id,route_id) REFERENCES routes(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS message_documents (profile_id TEXT NOT NULL, message_id TEXT NOT NULL, ordinal INTEGER NOT NULL, attachment_id TEXT NOT NULL, material_id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,message_id,ordinal), UNIQUE(profile_id,attachment_id), FOREIGN KEY(profile_id,message_id) REFERENCES messages(profile_id,id), FOREIGN KEY(profile_id,attachment_id) REFERENCES attachments(profile_id,id), FOREIGN KEY(profile_id,material_id) REFERENCES import_materials(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS import_blobs (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, sha256 TEXT NOT NULL, bytes BLOB NOT NULL, PRIMARY KEY(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS import_materials (profile_id TEXT NOT NULL, id TEXT NOT NULL, conversation_id TEXT NOT NULL, operation_id TEXT NOT NULL, original_blob_id TEXT NOT NULL, extracted_blob_id TEXT, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), UNIQUE(profile_id,id,conversation_id), FOREIGN KEY(profile_id,conversation_id) REFERENCES conversations(profile_id,id), FOREIGN KEY(profile_id,operation_id) REFERENCES operations(profile_id,id), FOREIGN KEY(profile_id,original_blob_id) REFERENCES import_blobs(profile_id,id), FOREIGN KEY(profile_id,extracted_blob_id) REFERENCES import_blobs(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS attachments (profile_id TEXT NOT NULL, id TEXT NOT NULL, conversation_id TEXT NOT NULL, material_id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,conversation_id) REFERENCES conversations(profile_id,id), FOREIGN KEY(profile_id,material_id,conversation_id) REFERENCES import_materials(profile_id,id,conversation_id))",
            "CREATE TABLE IF NOT EXISTS chat_policies (profile_id TEXT NOT NULL, route_id TEXT NOT NULL, route_revision INTEGER NOT NULL, context_tokens INTEGER NOT NULL CHECK(context_tokens>=1024), PRIMARY KEY(profile_id,route_id), FOREIGN KEY(profile_id,route_id) REFERENCES routes(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS chat_runs (profile_id TEXT NOT NULL, operation_id TEXT NOT NULL, conversation_id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,operation_id), FOREIGN KEY(profile_id,operation_id) REFERENCES operations(profile_id,id), FOREIGN KEY(profile_id,conversation_id) REFERENCES conversations(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS chat_replay (profile_id TEXT NOT NULL, message_id TEXT NOT NULL, scope TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,message_id), FOREIGN KEY(profile_id,message_id) REFERENCES messages(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS conversations (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS messages (profile_id TEXT NOT NULL, id TEXT NOT NULL, conversation_id TEXT NOT NULL, sequence INTEGER NOT NULL CHECK(sequence>0), revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), UNIQUE(profile_id,conversation_id,sequence), FOREIGN KEY(profile_id,conversation_id) REFERENCES conversations(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS conversation_cursors (id TEXT PRIMARY KEY, profile_id TEXT NOT NULL, conversation_id TEXT NOT NULL, kind TEXT NOT NULL, after_key TEXT NOT NULL, page_limit INTEGER NOT NULL)",
            "CREATE TABLE IF NOT EXISTS installation_hmac (id INTEGER PRIMARY KEY CHECK(id=1), credential_ref TEXT NOT NULL)",
            "CREATE TABLE IF NOT EXISTS profile_cursors (id TEXT PRIMARY KEY, after_id TEXT NOT NULL, page_limit INTEGER NOT NULL)",
            "CREATE TABLE IF NOT EXISTS profiles (id TEXT PRIMARY KEY, revision INTEGER NOT NULL, body TEXT NOT NULL)",
            "CREATE TABLE IF NOT EXISTS connections (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS routes (profile_id TEXT NOT NULL, id TEXT NOT NULL, connection_id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id) REFERENCES profiles(id), FOREIGN KEY(profile_id,connection_id) REFERENCES connections(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS operations (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS connection_models (profile_id TEXT NOT NULL, connection_id TEXT NOT NULL, connection_revision INTEGER NOT NULL, credential_revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,connection_id), FOREIGN KEY(profile_id,connection_id) REFERENCES connections(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS profile_events (profile_id TEXT NOT NULL REFERENCES profiles(id), sequence INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,sequence))",
        ] {sqlx::query(statement).execute(&mut *tx).await?;}
        // 4B-3: all references retain profile scope; generated FK columns bind DTOs.
        for statement in [
            "CREATE TABLE IF NOT EXISTS memory_records (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id))",
            "CREATE UNIQUE INDEX IF NOT EXISTS one_working_record ON memory_records(profile_id) WHERE json_extract(body,'$.kind')='working'",
            "CREATE TABLE IF NOT EXISTS memory_proposals (profile_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, operation_id TEXT GENERATED ALWAYS AS (json_extract(body,'$.operationId')) STORED, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,operation_id) REFERENCES operations(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS memory_decisions (profile_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, proposal_id TEXT GENERATED ALWAYS AS (json_extract(body,'$.proposalId')) STORED, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,proposal_id) REFERENCES memory_proposals(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS memory_attempts (profile_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, proposal_id TEXT GENERATED ALWAYS AS (json_extract(body,'$.proposalId')) STORED, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,proposal_id) REFERENCES memory_proposals(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS memory_versions (profile_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, record_id TEXT GENERATED ALWAYS AS (json_extract(body,'$.recordId')) STORED, decision_id TEXT GENERATED ALWAYS AS (json_extract(body,'$.decisionReceiptId')) STORED, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,record_id) REFERENCES memory_records(profile_id,id), FOREIGN KEY(profile_id,decision_id) REFERENCES memory_decisions(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS memory_runs (profile_id TEXT NOT NULL, operation_id TEXT NOT NULL, record_id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,operation_id), FOREIGN KEY(profile_id,operation_id) REFERENCES operations(profile_id,id), FOREIGN KEY(profile_id,record_id) REFERENCES memory_records(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS memory_contexts (profile_id TEXT NOT NULL, route_id TEXT NOT NULL, scope_id TEXT NOT NULL, context_tokens INTEGER NOT NULL CHECK(context_tokens>=1024 AND context_tokens<=2000000), PRIMARY KEY(profile_id,route_id), FOREIGN KEY(profile_id,route_id) REFERENCES routes(profile_id,id))",
        ] {sqlx::query(statement).execute(&mut *tx).await?;}
        // v10: human annotations are separate from frozen DTOs and Primary-approved text.
        for statement in [
            "CREATE TABLE IF NOT EXISTS memory_metadata (profile_id TEXT NOT NULL, record_id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,record_id), FOREIGN KEY(profile_id,record_id) REFERENCES memory_records(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS memory_version_metadata (profile_id TEXT NOT NULL, version_id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,version_id), FOREIGN KEY(profile_id,version_id) REFERENCES memory_versions(profile_id,id))",
        ] {sqlx::query(statement).execute(&mut *tx).await?;}
        // v11: profile-scoped imported source material stays independent of conversations.
        // Knowledge and guidance reference immutable imported material; frozen P2 DTOs already define these records.
        for statement in [
            "CREATE TABLE IF NOT EXISTS profile_import_materials (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, operation_id TEXT NOT NULL, original_blob_id TEXT NOT NULL, extracted_blob_id TEXT, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,operation_id) REFERENCES operations(profile_id,id), FOREIGN KEY(profile_id,original_blob_id) REFERENCES import_blobs(profile_id,id), FOREIGN KEY(profile_id,extracted_blob_id) REFERENCES import_blobs(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS knowledge_sources (profile_id TEXT NOT NULL, id TEXT NOT NULL, material_id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), UNIQUE(profile_id,material_id), FOREIGN KEY(profile_id,material_id) REFERENCES profile_import_materials(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS persistent_guidance (profile_id TEXT NOT NULL, id TEXT NOT NULL, material_id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), UNIQUE(profile_id,material_id), FOREIGN KEY(profile_id,material_id) REFERENCES profile_import_materials(profile_id,id))",
        ] {sqlx::query(statement).execute(&mut *tx).await?;}
        let timestamp=chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true);
        let profiles=sqlx::query("SELECT id FROM profiles").fetch_all(&mut *tx).await?;
        for row in profiles {
            let profile=row.get::<&str,_>("id");
            let record=json!({"schemaVersion":1,"id":format!("working-{profile}"),"profileId":profile,"revision":1,"createdAt":timestamp,"kind":"working","state":"empty"});
            sqlx::query("INSERT OR IGNORE INTO memory_records(profile_id,id,revision,body) VALUES(?,?,1,?)").bind(profile).bind(record["id"].as_str().unwrap()).bind(record.to_string()).execute(&mut *tx).await?;
        }
        // Durable app-side intent; no success receipt exists until both stores
        // have completed deletion. FK keeps an unfinished profile available.
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_deletion_jobs (profile_id TEXT PRIMARY KEY REFERENCES profiles(id), request_id TEXT NOT NULL UNIQUE CHECK(length(request_id) BETWEEN 1 AND 128), fingerprint TEXT NOT NULL CHECK(length(fingerprint)=64), expected_revision INTEGER NOT NULL CHECK(expected_revision>0))").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS community_host_binding (id INTEGER PRIMARY KEY CHECK(id=1), registry_binding TEXT NOT NULL CHECK(length(registry_binding)=64))").execute(&mut *tx).await?;
        // A restarted process cannot resume a network request. Keep a durable safe error.
        let pending=sqlx::query("SELECT profile_id,id,revision,body FROM operations WHERE json_extract(body,'$.status') IN ('queued','running')").fetch_all(&mut *tx).await?;
        for row in pending {
            let mut op:Value=serde_json::from_str(row.get::<&str,_>("body")).map_err(|_|sqlx::Error::Protocol("invalid stored operation".into()))?;
            if !schema::dto("Operation",&op)||op["profileId"]!=row.get::<&str,_>("profile_id")||op["id"]!=row.get::<&str,_>("id")||op["revision"].as_i64()!=Some(row.get::<i64,_>("revision")){return Err(sqlx::Error::Protocol("invalid stored operation".into()))}
            op["status"]=json!("interrupted");op["revision"]=json!(op["revision"].as_i64().unwrap_or(0)+1);
            op["finishedAt"]=json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true));
            op["error"]=json!({"code":"OPERATION_INTERRUPTED","messageKey":"error.operation_interrupted","retryable":true,"operationId":op["id"]});
            if !schema::dto("Operation",&op){return Err(sqlx::Error::Protocol("invalid stored operation".into()))}
            sqlx::query("UPDATE operations SET revision=?,body=? WHERE profile_id=? AND id=?").bind(op["revision"].as_i64().unwrap()).bind(op.to_string()).bind(row.get::<&str,_>("profile_id")).bind(row.get::<&str,_>("id")).execute(&mut *tx).await?;
            let profile=row.get::<&str,_>("profile_id");
            let sequence:i64=sqlx::query_scalar("SELECT COALESCE(MAX(sequence),0)+1 FROM profile_events WHERE profile_id=?").bind(profile).fetch_one(&mut *tx).await?;
            let event=serde_json::json!({"contractVersion":1,"eventId":uuid::Uuid::new_v4().to_string(),"profileId":profile,"operationId":op["id"],"sequence":sequence,"eventType":"operation.changed","occurredAt":op["finishedAt"],"payload":op});
            sqlx::query("INSERT INTO profile_events(profile_id,sequence,body) VALUES(?,?,?)").bind(profile).bind(sequence).bind(event.to_string()).execute(&mut *tx).await?;

        }
        sqlx::query("UPDATE memory_proposals SET revision=revision+1,body=json_set(body,'$.revision',revision+1,'$.state','failed') WHERE json_extract(body,'$.state')='pending' AND EXISTS(SELECT 1 FROM operations o WHERE o.profile_id=memory_proposals.profile_id AND o.id=memory_proposals.operation_id AND json_extract(o.body,'$.status') IN ('failed','cancelled','interrupted'))").execute(&mut *tx).await?;
        // v12: long conversations retain immutable raw messages while Context Segments bound model context.
        sqlx::query("CREATE TABLE IF NOT EXISTS context_segments (profile_id TEXT NOT NULL, id TEXT NOT NULL, conversation_id TEXT NOT NULL, first_message_sequence INTEGER NOT NULL CHECK(first_message_sequence>0), last_message_sequence INTEGER NOT NULL CHECK(last_message_sequence>=first_message_sequence), state TEXT NOT NULL CHECK(state IN ('open','sealed')), revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), UNIQUE(profile_id,conversation_id,first_message_sequence), FOREIGN KEY(profile_id,conversation_id) REFERENCES conversations(profile_id,id))").execute(&mut *tx).await?;
        sqlx::query("CREATE UNIQUE INDEX IF NOT EXISTS one_open_context_segment ON context_segments(profile_id,conversation_id) WHERE state='open'").execute(&mut *tx).await?;
        // Imported originals survive a crash; interrupted extraction is never presented as ready.
        sqlx::query("UPDATE import_materials SET revision=revision+1,body=json_set(body,'$.revision',revision+1,'$.parseState','failed','$.errorCode','OPERATION_INTERRUPTED') WHERE json_extract(body,'$.parseState')='pending'").execute(&mut *tx).await?;
        sqlx::query("UPDATE profile_import_materials SET revision=revision+1,body=json_set(body,'$.revision',revision+1,'$.parseState','failed','$.errorCode','OPERATION_INTERRUPTED') WHERE json_extract(body,'$.parseState')='pending'").execute(&mut *tx).await?;
        sqlx::query("UPDATE attachments SET revision=revision+1,body=json_set(body,'$.revision',revision+1,'$.state','failed') WHERE EXISTS(SELECT 1 FROM import_materials m WHERE m.profile_id=attachments.profile_id AND m.id=attachments.material_id AND json_extract(m.body,'$.errorCode')='OPERATION_INTERRUPTED') AND json_extract(body,'$.state')='staged'").execute(&mut *tx).await?;

        // 4B-9 EXP-0: durable Experimental foundation. These records store technical continuity
        // and AI-selected plans/decisions; no scheduler or model call is activated by this migration.
        for statement in [
            "CREATE TABLE IF NOT EXISTS experimental_instances (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), UNIQUE(profile_id))",
            "CREATE TABLE IF NOT EXISTS experimental_wake_plans (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_decisions (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_refusals (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_work_episodes (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_technical_checkpoints (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, episode_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id), FOREIGN KEY(profile_id,episode_id) REFERENCES experimental_work_episodes(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_semantic_checkpoints (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, episode_id TEXT NOT NULL, technical_checkpoint_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id), FOREIGN KEY(profile_id,episode_id) REFERENCES experimental_work_episodes(profile_id,id), FOREIGN KEY(profile_id,technical_checkpoint_id) REFERENCES experimental_technical_checkpoints(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_actions (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_event_cursors (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), UNIQUE(profile_id,instance_id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_internal_state_blobs (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, id TEXT NOT NULL, sha256 TEXT NOT NULL, bytes BLOB NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_internal_state_snapshots (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, elapsed_ms INTEGER NOT NULL CHECK(elapsed_ms>=0), body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_internal_state_events (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, snapshot_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id), FOREIGN KEY(profile_id,snapshot_id) REFERENCES experimental_internal_state_snapshots(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_wake_candidates (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, snapshot_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id), FOREIGN KEY(profile_id,snapshot_id) REFERENCES experimental_internal_state_snapshots(profile_id,id))"
        ] { sqlx::query(statement).execute(&mut *tx).await?; }
        // EXP-1 restart recovery: a process cannot remain the owner of an in-flight decision or external send.
        // Preserve the AI-selected wake plan; only technical execution state is recovered.
        // 4B-11: generated private notes are separate from technical ledgers and public output.
        for statement in [
            "CREATE TABLE IF NOT EXISTS experimental_reflection_runs (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_private_reflections (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, run_id TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id), FOREIGN KEY(profile_id,run_id) REFERENCES experimental_reflection_runs(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_self_reviews (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, reflection_id TEXT NOT NULL, candidate_index INTEGER NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), UNIQUE(profile_id,instance_id,reflection_id,candidate_index), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id), FOREIGN KEY(profile_id,reflection_id) REFERENCES experimental_private_reflections(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_self_records (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, id TEXT NOT NULL, review_id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id), FOREIGN KEY(profile_id,review_id) REFERENCES experimental_self_reviews(profile_id,id))",
        ] {sqlx::query(statement).execute(&mut *tx).await?;}
        sqlx::query("UPDATE experimental_reflection_runs SET revision=revision+1,body=json_set(body,'$.revision',revision+1,'$.status','interrupted','$.errorCode','OPERATION_INTERRUPTED','$.finishedAt',?) WHERE json_extract(body,'$.status')='running'").bind(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true)).execute(&mut *tx).await?;
        let recovery_now=chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true);
        sqlx::query("UPDATE experimental_instances SET revision=revision+1, body=json_set(body,'$.revision',revision+1,'$.runtimeGeneration',json_extract(body,'$.runtimeGeneration')+1,'$.status','interrupted','$.updatedAt',?) WHERE json_extract(body,'$.status')='running'").bind(&recovery_now).execute(&mut *tx).await?;
        sqlx::query("UPDATE experimental_actions SET revision=revision+1, body=json_set(body,'$.revision',revision+1,'$.state','uncertain','$.updatedAt',?) WHERE json_extract(body,'$.state')='sent'").bind(&recovery_now).execute(&mut *tx).await?;
        // 4B-14 local Autonomous pilot: durable versioned proposals, negotiation rounds, and provider call budgets.
        for statement in [
            "CREATE TABLE IF NOT EXISTS experimental_proposals (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, id TEXT NOT NULL, version INTEGER NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_proposal_rounds (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, proposal_id TEXT NOT NULL, id TEXT NOT NULL, round_number INTEGER NOT NULL, version INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,id), FOREIGN KEY(profile_id,proposal_id) REFERENCES experimental_proposals(profile_id,id))",
            "CREATE TABLE IF NOT EXISTS experimental_provider_budgets (profile_id TEXT NOT NULL, instance_id TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(profile_id,instance_id), FOREIGN KEY(profile_id,instance_id) REFERENCES experimental_instances(profile_id,id))",
        ] {sqlx::query(statement).execute(&mut *tx).await?;}
        // 4B-12/13 MCP client: per-profile isolated MCP server bindings and allowlists (credentials stay in Vault).
        sqlx::query("CREATE TABLE IF NOT EXISTS mcp_servers (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        // 4B-12 Community social: per-profile community endpoints, maintenance state, and signed-write settings (tokens stay in Vault).
        sqlx::query("CREATE TABLE IF NOT EXISTS community_accounts (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        // 4B-12/13 Skills: per-profile declarative skills with strict no-self-grant capability allowlists.
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_skills (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        // UX-4: persistent per-profile autonomy policy, P-256 passport (DID), A2A signed diplomacy messages, and Email sense accounts.
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_autonomy_policies (profile_id TEXT PRIMARY KEY REFERENCES profiles(id), revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL)").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_passports (profile_id TEXT PRIMARY KEY REFERENCES profiles(id), revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL)").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_a2a_messages (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_email_accounts (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_email_messages (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        sqlx::query("UPDATE profile_email_messages SET revision=revision+1, body=json_set(body,'$.deliveryStatus','uncertain','$.statusDetail','Application restarted while SMTP handoff was in progress','$.updatedAt',?) WHERE json_extract(body,'$.deliveryStatus')='queued'").bind(&recovery_now).execute(&mut *tx).await?;
        // UX-5: Sovereignty Layer (real EVM/x402 EOA wallet + Infura RPC, ledger, real Survival Capsules & archive sync config).
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_x402_wallets (profile_id TEXT PRIMARY KEY REFERENCES profiles(id), revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL)").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_x402_ledger (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_survival_capsules (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_capsule_sync_configs (profile_id TEXT PRIMARY KEY REFERENCES profiles(id), revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL)").execute(&mut *tx).await?;
        // UX-6: Built-in web search (Primary + Fallback) and D/W/M API token & USD energy budgets.
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_web_search_configs (profile_id TEXT PRIMARY KEY REFERENCES profiles(id), revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL)").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_energy_budgets (profile_id TEXT PRIMARY KEY REFERENCES profiles(id), revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL)").execute(&mut *tx).await?;
        // UX-7: Home Window (asynchronous Home Board and Reading Shelf bookmarks).
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_home_board (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_home_bookmarks (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        // UX-8: Context Watchdog, Pre-Compaction Session Handoffs, and Self-Initiative Rhythm.
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_session_handoffs (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_home_initiative (profile_id TEXT PRIMARY KEY REFERENCES profiles(id), revision INTEGER NOT NULL CHECK(revision>=1), body TEXT NOT NULL)").execute(&mut *tx).await?;
        // UX-10: Actor Mailbox (`profile_actor_inbox`) and Durable Task Outbox (`profile_actor_tasks`).
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_actor_inbox (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, status TEXT NOT NULL CHECK(status IN ('unread','delivered','acknowledged')), event_kind TEXT NOT NULL, body TEXT NOT NULL, created_at TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_actor_tasks (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, status TEXT NOT NULL CHECK(status IN ('queued','running','completed','failed','uncertain')), task_kind TEXT NOT NULL, body TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        sqlx::query("UPDATE profile_actor_tasks SET status='uncertain', body=json_set(body,'$.status','uncertain','$.updatedAt',?), updated_at=? WHERE status IN ('queued','running')").bind(&recovery_now).bind(&recovery_now).execute(&mut *tx).await?;
        // UX-11: Resident Self-Goals and Active Advisor Corner Log.
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_resident_goals (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, status TEXT NOT NULL CHECK(status IN ('open','in_progress','done','dropped')), body TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS profile_advisor_log (profile_id TEXT NOT NULL REFERENCES profiles(id), id TEXT NOT NULL, author TEXT NOT NULL CHECK(author IN ('advisor','resident')), body TEXT NOT NULL, created_at TEXT NOT NULL, PRIMARY KEY(profile_id,id))").execute(&mut *tx).await?;
        sqlx::query("CREATE INDEX IF NOT EXISTS desk_versions_by_name ON profile_actor_inbox(profile_id,json_extract(body,'$.data.fileName')) WHERE event_kind='desk_note_version' AND status='acknowledged'").execute(&mut *tx).await?;
        crate::memory_receipts::scrub_existing(&mut tx,None).await?;
        sqlx::query("PRAGMA user_version=22").execute(&mut *tx).await?;tx.commit().await?;
        let store=Self{pool,path};store.preferences().await?;
        if let Some(path)=store.path.as_deref(){let _=crate::desk_store::reconcile_all(&store.pool,path).await;}
        Ok(store)
    }

    /// Re-wrap an already-open pool for internal/test composition. Backup/restore is unavailable because no filesystem path is attached.
    pub fn from_existing_pool(pool:SqlitePool)->Self{Self{pool,path:None}}

    pub fn database_path(&self)->Option<&Path>{self.path.as_deref()}
    pub async fn preferences(&self)->Result<Value,sqlx::Error>{
        let row=sqlx::query("SELECT revision,body FROM preferences WHERE id=1").fetch_one(&self.pool).await?;
        let p:Value=serde_json::from_str(row.get::<&str,_>("body")).map_err(|_|sqlx::Error::Protocol("invalid stored preferences".into()))?;
        if !schema::dto("AppPreferences",&p)||p["revision"].as_i64()!=Some(row.get("revision"))||!["en","pl"].contains(&p["locale"].as_str().unwrap_or(""))||!["orbital","aurora"].contains(&p["themeId"].as_str().unwrap_or("")){return Err(sqlx::Error::Protocol("invalid stored preferences".into()))}
        Ok(p)
    }
    pub async fn sequence(&self)->Result<i64,sqlx::Error>{sqlx::query_scalar("SELECT COALESCE(MAX(sequence),0) FROM app_events").fetch_one(&self.pool).await}
    pub async fn events(&self,after:i64,limit:i64)->Result<Value,sqlx::Error>{
        let rows=sqlx::query("SELECT body FROM app_events WHERE sequence>? ORDER BY sequence LIMIT ?").bind(after).bind(limit).fetch_all(&self.pool).await?;
        let items:Vec<Value>=rows.iter().map(|r|serde_json::from_str(r.get::<&str,_>("body"))).collect::<Result<_,_>>().map_err(|_|sqlx::Error::Protocol("invalid event".into()))?;
        if items.iter().any(|v|!schema::dto("AppEvent",v)){return Err(sqlx::Error::Protocol("invalid event".into()))}
        let sequence=self.sequence().await?;
        let last=items.last().and_then(|e|e["sequence"].as_i64()).unwrap_or(after);
        Ok(json!({"items":items,"lastSequence":sequence,"hasMore":last<sequence}))
    }
}
