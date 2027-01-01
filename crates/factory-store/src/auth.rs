use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{StoreError, StoreResult};

pub const AUTH_DB_FILENAME: &str = "auth.db";

/// Scopes granted to local-only scoped bearer tokens stored in `auth.db` (RFC-006 §2.3).
///
/// Strictly separated from `state.db` so SQLite snapshots never carry authentication material.
/// An `intake:write` token can ONLY enqueue/update `Queued` Requirements — it can NEVER start
/// Runs, resolve gates, steer agents, or mutate Personas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum TokenScope {
    #[serde(rename = "read_only", alias = "read")]
    ReadOnly,
    #[serde(rename = "intake", alias = "intake:write")]
    Intake,
    #[serde(rename = "operator")]
    Operator,
    #[serde(rename = "admin")]
    Admin,
}

impl TokenScope {
    // Source compatibility for existing integrations.
    #[allow(non_upper_case_globals)]
    pub const Read: Self = Self::ReadOnly;
    #[allow(non_upper_case_globals)]
    pub const IntakeWrite: Self = Self::Intake;

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Intake => "intake",
            Self::Operator => "operator",
            Self::Admin => "admin",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "read_only" | "read" => Ok(Self::ReadOnly),
            "intake" | "intake:write" => Ok(Self::Intake),
            "operator" => Ok(Self::Operator),
            "admin" => Ok(Self::Admin),
            other => Err(format!(
                "unknown token scope `{other}` (valid scopes: read_only, intake, operator, admin)"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenRecord {
    pub id: String,
    pub label: String,
    pub token_prefix: String,
    pub scopes: Vec<TokenScope>,
    pub created_at_ms: i64,
    pub revoked_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedToken {
    pub record: TokenRecord,
    /// Plaintext secret token shown ONCE at creation time (only its SHA-256 hash is stored).
    pub plaintext_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedToken {
    pub id: String,
    pub label: String,
    pub scopes: BTreeSet<TokenScope>,
}

impl VerifiedToken {
    pub fn has_scope(&self, scope: TokenScope) -> bool {
        self.scopes.contains(&scope)
            || self.scopes.contains(&TokenScope::Admin)
            || (scope != TokenScope::Admin && self.scopes.contains(&TokenScope::Operator))
    }
}

pub struct AuthStore {
    conn: Connection,
}

impl AuthStore {
    /// Open or create the separate local-only `auth.db` with strict Unix `0600` permissions
    /// enforced from file inception (propagating any permission failure loudly).
    pub fn open(path: impl AsRef<Path>) -> StoreResult<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                StoreError::CorruptRecord(format!(
                    "failed to create auth.db directory {}: {e}",
                    parent.display()
                ))
            })?;
        }
        create_owner_only_file_if_missing(path)?;
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "busy_timeout", 5000i64)?;
        let store = Self { conn };
        store.init_schema()?;
        enforce_owner_only_permissions(path)?;
        Ok(store)
    }

    pub fn open_in_memory() -> StoreResult<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> StoreResult<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS api_tokens (
                id TEXT PRIMARY KEY,
                label TEXT NOT NULL,
                token_prefix TEXT NOT NULL,
                token_sha256 TEXT NOT NULL UNIQUE,
                scopes_json TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL,
                revoked_at_ms INTEGER
            );
            CREATE INDEX IF NOT EXISTS idx_api_tokens_sha256 ON api_tokens(token_sha256);",
        )?;
        Ok(())
    }

    /// Issue a new high-entropy random bearer token (`ff_tok_<64 hex chars>`), persisting ONLY its SHA-256 hash.
    pub fn create_token(
        &self,
        label: &str,
        scopes: &[TokenScope],
        now_ms: i64,
    ) -> StoreResult<CreatedToken> {
        let clean_label = label.trim();
        if clean_label.is_empty() || clean_label.len() > 120 {
            return Err(StoreError::CorruptRecord(
                "token label must be 1..=120 non-empty characters".into(),
            ));
        }
        let unique_scopes: Vec<TokenScope> = scopes
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if unique_scopes.is_empty() {
            return Err(StoreError::CorruptRecord(
                "token must grant at least one scope (read_only, intake, operator, admin)".into(),
            ));
        }

        // 256 bits of CSPRNG entropy via two v4 UUIDs (32 random bytes = 64 hex chars).
        let plaintext_token = format!(
            "ff_tok_{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        );
        let token_prefix = plaintext_token[..15].to_string();
        let token_sha256 = sha256_hex(plaintext_token.as_bytes());
        let id = format!("tok-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let scopes_json = serde_json::to_string(&unique_scopes)?;

        self.conn.execute(
            "INSERT INTO api_tokens (id, label, token_prefix, token_sha256, scopes_json, created_at_ms, revoked_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            params![id, clean_label, token_prefix, token_sha256, scopes_json, now_ms],
        )?;

        Ok(CreatedToken {
            record: TokenRecord {
                id,
                label: clean_label.to_string(),
                token_prefix,
                scopes: unique_scopes,
                created_at_ms: now_ms,
                revoked_at_ms: None,
            },
            plaintext_token,
        })
    }

    /// Verify a plaintext bearer token against stored SHA-256 hashes, rejecting revoked tokens.
    pub fn verify_bearer_token(&self, plaintext: &str) -> StoreResult<Option<VerifiedToken>> {
        let trimmed = plaintext.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let digest = sha256_hex(trimmed.as_bytes());
        let row: Option<(String, String, String, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT id, label, scopes_json, revoked_at_ms FROM api_tokens WHERE token_sha256 = ?1",
                params![digest],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((id, label, scopes_json, revoked_at_ms)) = row else {
            return Ok(None);
        };
        if revoked_at_ms.is_some() {
            return Ok(None);
        }
        let scopes: Vec<TokenScope> = serde_json::from_str(&scopes_json)?;
        Ok(Some(VerifiedToken {
            id,
            label,
            scopes: scopes.into_iter().collect(),
        }))
    }

    pub fn list_tokens(&self) -> StoreResult<Vec<TokenRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, label, token_prefix, scopes_json, created_at_ms, revoked_at_ms
             FROM api_tokens ORDER BY created_at_ms DESC, id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let scopes_json: String = row.get(3)?;
            out.push(TokenRecord {
                id: row.get(0)?,
                label: row.get(1)?,
                token_prefix: row.get(2)?,
                scopes: serde_json::from_str(&scopes_json)?,
                created_at_ms: row.get(4)?,
                revoked_at_ms: row.get(5)?,
            });
        }
        Ok(out)
    }

    /// Revoke a token by ID; returns `Ok(true)` if an active token was revoked.
    pub fn revoke_token(&self, id: &str, now_ms: i64) -> StoreResult<bool> {
        let updated = self.conn.execute(
            "UPDATE api_tokens SET revoked_at_ms = ?1 WHERE id = ?2 AND revoked_at_ms IS NULL",
            params![now_ms, id],
        )?;
        Ok(updated > 0)
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn create_owner_only_file_if_missing(path: &Path) -> StoreResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .open(path)
            .map_err(|e| {
                StoreError::CorruptRecord(format!(
                    "failed to create owner-only auth.db at {}: {e}",
                    path.display()
                ))
            })?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn enforce_owner_only_permissions(path: &Path) -> StoreResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for suffix in ["", "-wal", "-shm"] {
            let mut os = path.as_os_str().to_os_string();
            os.push(suffix);
            let p = Path::new(&os);
            if p.exists() {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)).map_err(
                    |e| {
                        StoreError::CorruptRecord(format!(
                            "failed to enforce 0600 permissions on {}: {e}",
                            p.display()
                        ))
                    },
                )?;
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_scope_rows_decode_and_serialize_canonically() {
        let scopes: Vec<TokenScope> = serde_json::from_str(r#"["read","intake:write"]"#).unwrap();
        assert_eq!(scopes, [TokenScope::ReadOnly, TokenScope::Intake]);
        assert_eq!(
            serde_json::to_string(&scopes).unwrap(),
            r#"["read_only","intake"]"#
        );
    }

    #[test]
    fn auth_store_hashes_tokens_enforces_0600_and_revokes_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "factory-auth-test-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let db_path = dir.join(AUTH_DB_FILENAME);

        let store = AuthStore::open(&db_path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "auth.db must be owner-only 0600");
        }

        let created = store
            .create_token(
                "ci-intake",
                &[TokenScope::IntakeWrite, TokenScope::Read],
                100,
            )
            .unwrap();
        assert!(created.plaintext_token.starts_with("ff_tok_"));
        assert!(created.plaintext_token.len() >= 64);

        // Plaintext secret is never stored verbatim inside auth.db.
        let raw_db = std::fs::read(&db_path).unwrap();
        assert!(
            !raw_db
                .windows(created.plaintext_token.len())
                .any(|w| w == created.plaintext_token.as_bytes())
        );

        let verified = store
            .verify_bearer_token(&created.plaintext_token)
            .unwrap()
            .expect("valid token verifies");
        assert_eq!(verified.id, created.record.id);
        assert!(verified.has_scope(TokenScope::IntakeWrite));
        assert!(verified.has_scope(TokenScope::Read));

        assert!(store.verify_bearer_token("ff_tok_wrong").unwrap().is_none());
        assert!(store.revoke_token(&created.record.id, 200).unwrap());
        assert!(!store.revoke_token(&created.record.id, 201).unwrap());
        assert!(
            store
                .verify_bearer_token(&created.plaintext_token)
                .unwrap()
                .is_none()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
