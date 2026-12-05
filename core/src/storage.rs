use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::CoreError;
use crate::models::{IdentityInfo, PeerDevice};

/// 客户端本地 SQLite。
///
/// **私钥隔离**：本模块只存公钥与元数据，Ed25519 私钥/证书私钥不写入数据库。
pub struct Storage {
    conn: Connection,
}

impl Storage {
    pub fn open(data_dir: &str) -> Result<Self, CoreError> {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| CoreError::Storage(format!("创建数据目录失败：{e}")))?;
        let path = Path::new(data_dir).join("lanpulse.db");
        let conn = Connection::open(&path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let storage = Self { conn };
        storage.migrate()?;
        Ok(storage)
    }

    fn migrate(&self) -> Result<(), CoreError> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS self_identity (
                id            INTEGER PRIMARY KEY CHECK (id = 1),
                device_id     TEXT NOT NULL,
                name          TEXT NOT NULL,
                platform      TEXT NOT NULL,
                pubkey        TEXT NOT NULL,
                cert_fp       TEXT,
                server_url    TEXT NOT NULL,
                roster_version INTEGER NOT NULL DEFAULT 0,
                status        TEXT NOT NULL DEFAULT 'active'
            );

            CREATE TABLE IF NOT EXISTS self_identity_meta (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS peer_devices (
                device_id     TEXT PRIMARY KEY,
                name          TEXT NOT NULL,
                platform      TEXT NOT NULL,
                pubkey        TEXT NOT NULL,
                cert_fp       TEXT,
                capabilities  TEXT NOT NULL DEFAULT '[]',
                lan_endpoints TEXT NOT NULL DEFAULT '[]',
                status        TEXT NOT NULL DEFAULT 'active',
                updated_at    INTEGER NOT NULL DEFAULT 0
            );
            "#,
        )?;
        Ok(())
    }

    pub fn load_identity(&self) -> Result<Option<IdentityInfo>, CoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT device_id, name, platform, pubkey, cert_fp, server_url, roster_version, status
                 FROM self_identity WHERE id = 1",
                [],
                |row| {
                    Ok(IdentityInfo {
                        device_id: row.get(0)?,
                        group_id: String::new(),
                        name: row.get(1)?,
                        platform: row.get(2)?,
                        pubkey: row.get(3)?,
                        cert_fp: row.get(4)?,
                        server_url: row.get(5)?,
                        roster_version: row.get::<_, i64>(6)? as u64,
                        status: row.get(7)?,
                    })
                },
            )
            .optional()?;
        let Some(mut identity) = row else {
            return Ok(None);
        };
        identity.group_id = self
            .conn
            .query_row(
                "SELECT value FROM self_identity_meta WHERE key = 'group_id'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_default();
        Ok(Some(identity))
    }

    /// `group_id` 不属于文档规定的 `self_identity` 列，单独存 meta 表以便重启恢复。
    pub fn save_identity(&self, identity: &IdentityInfo) -> Result<(), CoreError> {
        self.conn.execute(
            "INSERT INTO self_identity
                (id, device_id, name, platform, pubkey, cert_fp, server_url, roster_version, status)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                device_id = excluded.device_id,
                name = excluded.name,
                platform = excluded.platform,
                pubkey = excluded.pubkey,
                cert_fp = excluded.cert_fp,
                server_url = excluded.server_url,
                roster_version = excluded.roster_version,
                status = excluded.status",
            params![
                identity.device_id,
                identity.name,
                identity.platform,
                identity.pubkey,
                identity.cert_fp,
                identity.server_url,
                identity.roster_version as i64,
                identity.status,
            ],
        )?;
        self.conn.execute(
            "INSERT INTO self_identity_meta (key, value) VALUES ('group_id', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![identity.group_id],
        )?;
        Ok(())
    }

    pub fn set_roster_version(&self, version: u64) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE self_identity SET roster_version = ?1 WHERE id = 1",
            params![version as i64],
        )?;
        Ok(())
    }

    pub fn set_identity_status(&self, status: &str) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE self_identity SET status = ?1 WHERE id = 1",
            params![status],
        )?;
        Ok(())
    }

    pub fn upsert_peers(&self, peers: &[PeerDevice]) -> Result<(), CoreError> {
        for peer in peers {
            let capabilities = serde_json::to_string(&peer.capabilities)?;
            let endpoints = serde_json::to_string(&peer.lan_endpoints)?;
            self.conn.execute(
                "INSERT INTO peer_devices
                    (device_id, name, platform, pubkey, cert_fp, capabilities, lan_endpoints, status, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(device_id) DO UPDATE SET
                    name = excluded.name,
                    platform = excluded.platform,
                    pubkey = excluded.pubkey,
                    cert_fp = excluded.cert_fp,
                    capabilities = excluded.capabilities,
                    lan_endpoints = excluded.lan_endpoints,
                    status = excluded.status,
                    updated_at = excluded.updated_at",
                params![
                    peer.device_id,
                    peer.name,
                    peer.platform,
                    peer.pubkey,
                    peer.cert_fp,
                    capabilities,
                    endpoints,
                    peer.status,
                    peer.updated_at,
                ],
            )?;
        }
        Ok(())
    }

    pub fn set_peer_status(&self, device_id: &str, status: &str) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE peer_devices SET status = ?1, updated_at = ?2 WHERE device_id = ?3",
            params![status, crate::crypto::now_ms(), device_id],
        )?;
        Ok(())
    }

    pub fn list_peers(&self) -> Result<Vec<PeerDevice>, CoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT device_id, name, platform, pubkey, cert_fp, capabilities, lan_endpoints, status, updated_at
             FROM peer_devices ORDER BY device_id",
        )?;
        let rows = stmt.query_map([], |row| {
            let capabilities: String = row.get(5)?;
            let endpoints: String = row.get(6)?;
            Ok(PeerDevice {
                device_id: row.get(0)?,
                name: row.get(1)?,
                platform: row.get(2)?,
                pubkey: row.get(3)?,
                cert_fp: row.get(4)?,
                capabilities: serde_json::from_str(&capabilities).unwrap_or_default(),
                lan_endpoints: serde_json::from_str(&endpoints).unwrap_or_default(),
                status: row.get(7)?,
                updated_at: row.get(8)?,
            })
        })?;
        let mut peers = Vec::new();
        for row in rows {
            peers.push(row?);
        }
        Ok(peers)
    }
}
