use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};

use crate::model::{
    AuthMethod, ConnectionBackup, Credential, CredentialKind, DirectoryBookmark, ForwardDirection,
    ForwardRule, Group, Host,
};

const SCHEMA_VERSION: i64 = 10;
pub const DIRECTORY_BOOKMARK_LIMIT: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SidebarLayout {
    pub sidebar_hidden: bool,
    pub hosts_hidden: bool,
    pub monitor_hidden: bool,
    pub process_sort_cpu: bool,
    pub width: u32,
    pub monitor_height: u32,
}

impl Default for SidebarLayout {
    fn default() -> Self {
        Self {
            sidebar_hidden: false,
            hosts_hidden: false,
            monitor_hidden: false,
            process_sort_cpu: false,
            width: 280,
            monitor_height: 440,
        }
    }
}

pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Clone for Store {
    fn clone(&self) -> Self {
        Self {
            conn: Arc::clone(&self.conn),
        }
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating data directory {}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("opening database {}", path.display()))?;
        Self::from_conn(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::from_conn(Connection::open_in_memory()?)
    }

    fn from_conn(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version == 0 {
            conn.execute_batch(
                "CREATE TABLE groups (
                    id         TEXT PRIMARY KEY,
                    name       TEXT NOT NULL,
                    parent_id  TEXT REFERENCES groups(id) ON DELETE CASCADE,
                    sort_order INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE hosts (
                    id           TEXT PRIMARY KEY,
                    name         TEXT NOT NULL,
                    group_id     TEXT REFERENCES groups(id) ON DELETE SET NULL,
                    address      TEXT NOT NULL,
                    port         INTEGER NOT NULL DEFAULT 22,
                    username     TEXT NOT NULL DEFAULT '',
                    auth_kind    TEXT NOT NULL,
                    auth_ref     TEXT NOT NULL DEFAULT '',
                    sort_order   INTEGER NOT NULL DEFAULT 0,
                    jump_host_id TEXT REFERENCES hosts(id) ON DELETE SET NULL
                );
                CREATE TABLE credentials (
                    id       TEXT PRIMARY KEY,
                    name     TEXT NOT NULL,
                    kind     TEXT NOT NULL,
                    key_path TEXT NOT NULL DEFAULT ''
                );
                CREATE TABLE forward_rules (
                    id          TEXT PRIMARY KEY,
                    host_id     TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
                    direction   TEXT NOT NULL,
                    listen_host TEXT NOT NULL DEFAULT '',
                    listen_port INTEGER NOT NULL,
                    target_host TEXT NOT NULL,
                    target_port INTEGER NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 1
                );",
            )?;
            conn.pragma_update(None, "user_version", 3)?;
        } else if version == 1 {
            conn.execute_batch(
                "ALTER TABLE hosts ADD COLUMN jump_host_id TEXT REFERENCES hosts(id) ON DELETE SET NULL;
                CREATE TABLE forward_rules (
                    id          TEXT PRIMARY KEY,
                    host_id     TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
                    direction   TEXT NOT NULL,
                    listen_host TEXT NOT NULL DEFAULT '',
                    listen_port INTEGER NOT NULL,
                    target_host TEXT NOT NULL,
                    target_port INTEGER NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 1
                );",
            )?;
            conn.pragma_update(None, "user_version", 3)?;
        } else if version == 2 {
            conn.execute_batch(
                "ALTER TABLE forward_rules ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1;",
            )?;
            conn.pragma_update(None, "user_version", 3)?;
        } else if !(3..=SCHEMA_VERSION).contains(&version) {
            anyhow::bail!("unsupported database schema version {version}");
        }
        if version < 4 {
            let migration = conn.unchecked_transaction()?;
            migration.execute_batch(
                "CREATE TABLE directory_bookmarks (
                    host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
                    path TEXT NOT NULL,
                    PRIMARY KEY (host_id, path)
                );",
            )?;
            migration.pragma_update(None, "user_version", 4)?;
            migration.commit()?;
        }
        if version < 5 {
            let migration = conn.unchecked_transaction()?;
            migration.execute_batch(
                "CREATE TABLE host_systems (
                    host_id TEXT PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE,
                    family TEXT NOT NULL,
                    label TEXT NOT NULL
                );",
            )?;
            migration.pragma_update(None, "user_version", 5)?;
            migration.commit()?;
        }
        if version < 6 {
            let migration = conn.unchecked_transaction()?;
            migration.execute_batch(
                "ALTER TABLE forward_rules ADD COLUMN name TEXT NOT NULL DEFAULT '';",
            )?;
            migration.pragma_update(None, "user_version", 6)?;
            migration.commit()?;
        }
        if version < 7 {
            let migration = conn.unchecked_transaction()?;
            migration.execute_batch("ALTER TABLE hosts ADD COLUMN http_alias TEXT;")?;
            migration.pragma_update(None, "user_version", 7)?;
            migration.commit()?;
        }
        if version < 8 {
            let migration = conn.unchecked_transaction()?;
            migration.execute_batch(
                "ALTER TABLE credentials ADD COLUMN sync_key_id TEXT;
                 CREATE INDEX credentials_sync_key ON credentials(sync_key_id);
                 CREATE TABLE sync_shared_keys (id TEXT PRIMARY KEY, name TEXT NOT NULL);",
            )?;
            migration.pragma_update(None, "user_version", 8)?;
            migration.commit()?;
        }
        if version < 9 {
            let migration = conn.unchecked_transaction()?;
            migration
                .execute_batch("ALTER TABLE hosts ADD COLUMN notes TEXT NOT NULL DEFAULT '';")?;
            migration.pragma_update(None, "user_version", 9)?;
            migration.commit()?;
        }
        if version < 10 {
            let migration = conn.unchecked_transaction()?;
            migration.execute_batch("ALTER TABLE hosts ADD COLUMN icon_override TEXT;")?;
            migration.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            migration.commit()?;
        }
        conn.execute_batch(
            "DROP TABLE IF EXISTS sync_pending;
             DROP TABLE IF EXISTS sync_recording;
             CREATE TABLE IF NOT EXISTS sync_baselines (
                 source TEXT PRIMARY KEY, envelope BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS credential_order (
                 credential_id TEXT PRIMARY KEY REFERENCES credentials(id) ON DELETE CASCADE,
                 position INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS favorite_commands (
 id TEXT PRIMARY KEY, name TEXT NOT NULL, command TEXT NOT NULL,
 host_id TEXT REFERENCES hosts(id) ON DELETE CASCADE, sort_order INTEGER NOT NULL
 );
 CREATE TABLE IF NOT EXISTS local_recent_hosts (
                 sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                 host_id TEXT UNIQUE NOT NULL
             );
             CREATE TABLE IF NOT EXISTS local_host_activity (
                 host_id TEXT PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE,
                 connected_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS sidebar_layout (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 sidebar_hidden INTEGER NOT NULL,
                 hosts_hidden INTEGER NOT NULL,
                 width INTEGER NOT NULL,
                 monitor_height INTEGER NOT NULL
             );",
        )?;
        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('sidebar_layout') WHERE name='monitor_hidden')",
            [], |row| row.get::<_, bool>(0),
        )? {
            conn.execute_batch("ALTER TABLE sidebar_layout ADD COLUMN monitor_hidden INTEGER NOT NULL DEFAULT 0;")?;
        }
        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('sidebar_layout') WHERE name='process_sort_cpu')",
            [], |row| row.get::<_, bool>(0),
        )? {
            conn.execute_batch("ALTER TABLE sidebar_layout ADD COLUMN process_sort_cpu INTEGER NOT NULL DEFAULT 0;")?;
        }
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn forget_recent_host(&self, id: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM local_recent_hosts WHERE host_id=?1", [id])?;
        Ok(())
    }
    pub fn clear_recent_hosts(&self) -> Result<()> {
        self.conn().execute("DELETE FROM local_recent_hosts", [])?;
        Ok(())
    }

    pub fn recent_host_ids(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT host_id FROM local_recent_hosts JOIN hosts ON hosts.id = host_id ORDER BY sequence DESC LIMIT 8")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn last_connections(&self) -> Result<HashMap<String, i64>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT host_id, connected_at FROM local_host_activity")?;
        Ok(stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn record_recent_host(&self, id: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("INSERT OR REPLACE INTO local_host_activity SELECT id, unixepoch() FROM hosts WHERE id=?1", [id])?;
        tx.execute(
            "INSERT OR REPLACE INTO local_recent_hosts(host_id) SELECT id FROM hosts WHERE id=?1",
            [id],
        )?;
        tx.execute("DELETE FROM local_recent_hosts WHERE host_id NOT IN (SELECT id FROM hosts)
            OR sequence NOT IN (SELECT sequence FROM local_recent_hosts ORDER BY sequence DESC LIMIT 8)", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn sidebar_layout(&self) -> Result<SidebarLayout> {
        use rusqlite::OptionalExtension as _;
        Ok(self.conn().query_row(
            "SELECT sidebar_hidden, hosts_hidden, width, monitor_height, monitor_hidden, process_sort_cpu FROM sidebar_layout WHERE id=1",
            [],
            |row| Ok(SidebarLayout {
                sidebar_hidden: row.get(0)?,
                process_sort_cpu: row.get(5)?,
                hosts_hidden: row.get(1)?,
                monitor_hidden: row.get::<_, bool>(4)? && !row.get::<_, bool>(1)?,
                width: row.get::<_, u32>(2)?.clamp(220, 540),
                monitor_height: row.get::<_, u32>(3)?.max(240),
            }),
        ).optional()?.unwrap_or_default())
    }

    pub fn save_sidebar_layout(&self, layout: SidebarLayout) -> Result<()> {
        self.conn().execute(
            "INSERT INTO sidebar_layout (id, sidebar_hidden, hosts_hidden, width, monitor_height, monitor_hidden, process_sort_cpu)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET sidebar_hidden=excluded.sidebar_hidden,
                 hosts_hidden=excluded.hosts_hidden, width=excluded.width,
                 monitor_height=excluded.monitor_height, monitor_hidden=excluded.monitor_hidden,
                 process_sort_cpu=excluded.process_sort_cpu",
            rusqlite::params![
                layout.sidebar_hidden,
                layout.hosts_hidden,
                layout.width,
                layout.monitor_height,
                layout.monitor_hidden && !layout.hosts_hidden,
                layout.process_sort_cpu
            ],
        )?;
        Ok(())
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn sync_baseline(&self, source: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT envelope FROM sync_baselines WHERE source=?1",
                [source],
                |row| row.get(0),
            )
            .optional()?)
    }

    fn syncable_change<T>(&self, edit: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let result = edit(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    // Groups

    pub fn groups(&self) -> Result<Vec<Group>> {
        Self::read_groups(&self.conn())
    }

    fn read_groups(conn: &Connection) -> Result<Vec<Group>> {
        let mut stmt = conn.prepare(
            "SELECT id, name, parent_id, sort_order FROM groups ORDER BY sort_order, name, id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Group {
                id: row.get(0)?,
                name: row.get(1)?,
                parent_id: row.get(2)?,
                sort_order: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn create_group(&self, name: &str, parent_id: Option<&str>) -> Result<Group> {
        self.syncable_change(|conn| Self::insert_group(conn, name, parent_id))
    }

    fn insert_group(conn: &Connection, name: &str, parent_id: Option<&str>) -> Result<Group> {
        let sort_order = next_sort_order(conn, "groups", parent_id, "parent_id")?;
        let group = Group {
            id: crate::new_id(),
            name: name.to_string(),
            parent_id: parent_id.map(str::to_string),
            sort_order,
        };
        conn.execute(
            "INSERT INTO groups (id, name, parent_id, sort_order) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![group.id, group.name, group.parent_id, group.sort_order],
        )?;
        Ok(group)
    }

    fn resolve_destination(
        conn: &Connection,
        parent: Option<&str>,
        new_name: Option<&str>,
    ) -> Result<Option<String>> {
        if let Some(id) = parent {
            anyhow::ensure!(
                conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM groups WHERE id=?1)",
                    [id],
                    |r| r.get::<_, bool>(0)
                )?,
                "Destination group no longer exists"
            );
        }
        if let Some(name) = new_name {
            let name = name.trim();
            anyhow::ensure!(!name.is_empty(), "Group name cannot be empty");
            anyhow::ensure!(
                !conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM groups WHERE parent_id IS ?1 AND name=?2)",
                    rusqlite::params![parent, name],
                    |r| r.get::<_, bool>(0)
                )?,
                "Group already exists"
            );
            return Ok(Some(Self::insert_group(conn, name, parent)?.id));
        }
        Ok(parent.map(str::to_owned))
    }

    pub fn update_group(&self, group: &Group) -> Result<()> {
        self.syncable_change(|conn| {
            if group.parent_id.as_deref() == Some(group.id.as_str()) {
                anyhow::bail!("a group cannot be its own parent");
            }
            if let Some(parent) = &group.parent_id
                && self.is_descendant(conn, parent, &group.id)?
            {
                anyhow::bail!("cannot move a group into its own descendant");
            }
            let changed = conn.execute(
                "UPDATE groups SET name = ?1, parent_id = ?2, sort_order = ?3 WHERE id = ?4",
                rusqlite::params![group.name, group.parent_id, group.sort_order, group.id],
            )?;
            anyhow::ensure!(changed == 1, "group {} not found", group.id);
            Ok(())
        })
    }

    pub fn move_group(&self, id: &str, parent_id: Option<&str>) -> Result<()> {
        self.syncable_change(|conn| {
            let current: Option<String> =
                conn.query_row("SELECT parent_id FROM groups WHERE id = ?1", [id], |row| {
                    row.get(0)
                })?;
            if current.as_deref() != parent_id {
                if let Some(parent) = parent_id {
                    anyhow::ensure!(
                        !self.is_descendant(conn, parent, id)?,
                        "cannot move a group into itself or its descendant"
                    );
                }
                let order = next_sort_order(conn, "groups", parent_id, "parent_id")?;
                conn.execute(
                    "UPDATE groups SET parent_id = ?1, sort_order = ?2 WHERE id = ?3",
                    rusqlite::params![parent_id, order, id],
                )?;
            }
            Ok(())
        })
    }

    pub fn place_group(&self, id: &str, anchor: &str, after: bool) -> Result<()> {
        self.syncable_change(|conn| {
            let parent: Option<String> = conn.query_row(
                "SELECT parent_id FROM groups WHERE id = ?1",
                [anchor],
                |row| row.get(0),
            )?;
            if let Some(parent) = &parent {
                anyhow::ensure!(
                    !self.is_descendant(conn, parent, id)?,
                    "cannot move a group into itself or its descendant"
                );
            }
            place_sibling(
                conn,
                "groups",
                "parent_id",
                parent.as_deref(),
                id,
                anchor,
                after,
            )
        })
    }

    /// Whether `candidate` sits below `ancestor` in the group tree.
    fn is_descendant(&self, conn: &Connection, candidate: &str, ancestor: &str) -> Result<bool> {
        let mut current = Some(candidate.to_string());
        while let Some(id) = current {
            if id == ancestor {
                return Ok(true);
            }
            current = conn
                .query_row("SELECT parent_id FROM groups WHERE id = ?1", [&id], |row| {
                    row.get(0)
                })
                .ok()
                .flatten();
        }
        Ok(false)
    }

    pub fn delete_group(&self, id: &str) -> Result<()> {
        self.syncable_change(|conn| {
            conn.execute("DELETE FROM groups WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    // Hosts

    pub fn hosts(&self) -> Result<Vec<Host>> {
        Self::read_hosts(&self.conn())
    }

    fn read_hosts(conn: &Connection) -> Result<Vec<Host>> {
        let mut stmt = conn.prepare(
            "SELECT id, name, group_id, address, port, username, auth_kind, auth_ref, sort_order, jump_host_id, http_alias, notes, icon_override
             FROM hosts ORDER BY sort_order, name, id",
        )?;
        let rows = stmt.query_map([], |row| {
            let auth_kind: String = row.get(6)?;
            let auth_ref: String = row.get(7)?;
            Ok(Host {
                id: row.get(0)?,
                name: row.get(1)?,
                group_id: row.get(2)?,
                address: row.get(3)?,
                port: row.get::<_, i64>(4)? as u16,
                username: row.get(5)?,
                auth: decode_auth(&auth_kind, &auth_ref),
                sort_order: row.get(8)?,
                jump_host_id: row.get(9)?,
                http_alias: row.get(10)?,
                notes: row.get(11)?,
                icon_override: row.get(12)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn host(&self, id: &str) -> Result<Option<Host>> {
        Ok(self.hosts()?.into_iter().find(|h| h.id == id))
    }

    pub fn host_systems(&self) -> Result<HashMap<String, (String, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT host_id, family, label FROM host_systems")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn remember_host_system(&self, host: &Host, family: &str, label: &str) -> Result<bool> {
        let changed = self.conn().execute(
            "INSERT INTO host_systems (host_id, family, label)
             SELECT id, ?5, ?6 FROM hosts
             WHERE id = ?1 AND address = ?2 AND port = ?3 AND jump_host_id IS ?4
             ON CONFLICT(host_id) DO UPDATE SET family = excluded.family, label = excluded.label",
            rusqlite::params![
                host.id,
                host.address,
                host.port,
                host.jump_host_id,
                family,
                label
            ],
        )?;
        Ok(changed != 0)
    }

    pub fn save_host(&self, host: &Host) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::write_host(&tx, host)?;
        tx.commit()?;
        Ok(())
    }

    fn write_host(conn: &Connection, host: &Host) -> Result<()> {
        anyhow::ensure!(!host.name.trim().is_empty(), "host name must not be empty");
        anyhow::ensure!(
            !host.address.trim().is_empty(),
            "host address must not be empty"
        );
        anyhow::ensure!(host.port > 0, "host port must be between 1 and 65535");
        let (auth_kind, auth_ref) = encode_auth(&host.auth);
        if let Some(group_id) = &host.group_id {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM groups WHERE id = ?1)",
                [group_id],
                |row| row.get(0),
            )?;
            anyhow::ensure!(exists, "group {group_id} not found");
        }
        if let AuthMethod::Credential { id } = &host.auth {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM credentials WHERE id = ?1)",
                [id],
                |row| row.get(0),
            )?;
            anyhow::ensure!(exists, "credential {id} not found");
        }
        if let Some(jump_id) = &host.jump_host_id {
            anyhow::ensure!(jump_id != &host.id, "a host cannot be its own jump host");
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM hosts WHERE id = ?1)",
                [jump_id],
                |row| row.get(0),
            )?;
            anyhow::ensure!(exists, "jump host {jump_id} not found");
        }
        conn.execute(
            "DELETE FROM host_systems WHERE host_id IN (
                SELECT id FROM hosts WHERE id = ?1
                AND (address != ?2 OR port != ?3 OR jump_host_id IS NOT ?4)
            )",
            rusqlite::params![host.id, host.address, host.port, host.jump_host_id],
        )?;
        conn.execute(
            "INSERT INTO hosts (id, name, group_id, address, port, username, auth_kind, auth_ref, sort_order, jump_host_id, http_alias, notes, icon_override)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name, group_id = excluded.group_id, address = excluded.address,
                port = excluded.port, username = excluded.username,
                auth_kind = excluded.auth_kind, auth_ref = excluded.auth_ref,
                sort_order = excluded.sort_order, jump_host_id = excluded.jump_host_id,
                http_alias = excluded.http_alias, notes = excluded.notes, icon_override = excluded.icon_override",
            rusqlite::params![
                host.id, host.name, host.group_id, host.address, host.port as i64,
                host.username, auth_kind, auth_ref, host.sort_order, host.jump_host_id, host.http_alias, host.notes, host.icon_override
            ],
        )?;
        Ok(())
    }

    pub fn duplicate_connection(&self, id: &str, name: &str) -> Result<Host> {
        let mut host = self.host(id)?.context("connection not found")?;
        let rules = self.forward_rules(id)?;
        host.id = crate::new_id();
        host.name = name.to_owned();
        host.auth = portable_auth(&host.auth);
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        host.sort_order = next_sort_order(&tx, "hosts", host.group_id.as_deref(), "group_id")?;
        Self::write_host(&tx, &host)?;
        for mut rule in rules {
            rule.id = crate::new_id();
            rule.host_id = host.id.clone();
            Self::write_forward_rule(&tx, &rule)?;
        }
        tx.commit()?;
        Ok(host)
    }

    pub fn directory_bookmarks(&self, host_id: &str) -> Result<Vec<String>> {
        Self::read_directory_bookmarks(&self.conn(), host_id)
    }

    fn read_directory_bookmarks(conn: &Connection, host_id: &str) -> Result<Vec<String>> {
        let mut stmt =
            conn.prepare("SELECT path FROM directory_bookmarks WHERE host_id = ?1 ORDER BY rowid")?;
        let rows = stmt.query_map([host_id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_directory_bookmark(&self, host_id: &str, path: &str) -> Result<()> {
        self.syncable_change(|conn| Self::write_directory_bookmark(conn, host_id, path))
    }

    fn write_directory_bookmark(conn: &Connection, host_id: &str, path: &str) -> Result<()> {
        anyhow::ensure!(
            !path.is_empty() && !path.contains('\0'),
            "invalid directory bookmark"
        );
        let changed = conn.execute(
            "INSERT INTO directory_bookmarks (host_id, path)
             SELECT ?1, ?2 WHERE (SELECT COUNT(*) FROM directory_bookmarks WHERE host_id = ?1) < ?3
             ON CONFLICT DO NOTHING",
            rusqlite::params![host_id, path, DIRECTORY_BOOKMARK_LIMIT as u32],
        )?;
        if changed == 0 {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM directory_bookmarks WHERE host_id = ?1 AND path = ?2)",
                rusqlite::params![host_id, path],
                |row| row.get(0),
            )?;
            anyhow::ensure!(exists, "directory bookmark limit reached");
        }
        Ok(())
    }

    pub fn remove_directory_bookmark(&self, host_id: &str, path: &str) -> Result<()> {
        self.syncable_change(|conn| {
            conn.execute(
                "DELETE FROM directory_bookmarks WHERE host_id = ?1 AND path = ?2",
                rusqlite::params![host_id, path],
            )?;
            Ok(())
        })
    }

    fn backup_directory_bookmarks(&self, host_id: &str) -> Result<Vec<DirectoryBookmark>> {
        Ok(self
            .directory_bookmarks(host_id)?
            .into_iter()
            .map(|path| DirectoryBookmark {
                host_id: host_id.to_owned(),
                path,
            })
            .collect())
    }

    fn read_favorites(conn: &Connection) -> Result<crate::sync::Favorites> {
        let mut stmt =
            conn.prepare("SELECT id,name,command,host_id,sort_order FROM favorite_commands")?;
        Ok(stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    crate::sync::Favorite {
                        name: row.get(1)?,
                        command: row.get(2)?,
                        host_id: row.get(3)?,
                        sort_order: row.get(4)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn favorites(&self) -> Result<crate::sync::Favorites> {
        Self::read_favorites(&self.conn())
    }
    fn write_favorites(conn: &Connection, items: &crate::sync::Favorites) -> Result<()> {
        conn.execute("DELETE FROM favorite_commands", [])?;
        let mut stmt=conn.prepare("INSERT INTO favorite_commands(id,name,command,host_id,sort_order) VALUES (?1,?2,?3,?4,?5)")?;
        for (id, item) in items {
            item.validate(id)?;
            stmt.execute(rusqlite::params![
                id,
                item.name,
                item.command,
                item.host_id,
                item.sort_order
            ])?;
        }
        Ok(())
    }
    pub fn save_favorites(
        &self,
        expected: &crate::sync::Favorites,
        next: &crate::sync::Favorites,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        anyhow::ensure!(Self::read_favorites(&tx)? == *expected, "favorites changed");
        Self::write_favorites(&tx, next)?;
        tx.commit()?;
        Ok(())
    }
    pub fn sync_snapshot(&self) -> Result<crate::sync::Snapshot> {
        Self::read_sync_snapshot(&self.conn())
    }

    fn read_sync_snapshot(conn: &Connection) -> Result<crate::sync::Snapshot> {
        use crate::sync;
        let mut snapshot = sync::Snapshot {
            favorites: Self::read_favorites(conn)?,
            ..Default::default()
        };
        for group in Self::read_groups(conn)? {
            snapshot.groups.insert(group.id.clone(), group);
        }
        {
            let mut query = conn.prepare("SELECT id, name FROM sync_shared_keys")?;
            snapshot.shared_keys = query
                .query_map([], |row| {
                    Ok((row.get(0)?, sync::SharedKey { name: row.get(1)? }))
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        let mut query = conn.prepare(
            "SELECT credentials.id, sync_key_id FROM credentials
             JOIN sync_shared_keys ON sync_shared_keys.id = credentials.sync_key_id
             WHERE kind = 'key'",
        )?;
        let key_ids: HashMap<String, String> = query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let shared_keys: HashMap<_, _> = Self::read_credentials(conn)?
            .into_iter()
            .filter(|credential| matches!(&credential.kind, CredentialKind::Key { .. }))
            .map(|credential| (credential.id, credential.name))
            .collect();
        for host in Self::read_hosts(conn)? {
            let bookmarks = Self::read_directory_bookmarks(conn, &host.id)?;
            for rule in Self::read_forward_rules(conn, &host.id)? {
                snapshot.forwards.insert(
                    rule.id,
                    sync::Forward {
                        name: rule.name,
                        host_id: rule.host_id,
                        direction: rule.direction,
                        listen_host: rule.listen_host,
                        listen_port: rule.listen_port,
                        target_host: rule.target_host,
                        target_port: rule.target_port,
                    },
                );
            }
            snapshot.hosts.insert(
                host.id,
                sync::Host {
                    name: host.name,
                    http_alias: host.http_alias,
                    notes: host.notes,
                    icon_override: host.icon_override,
                    group_id: host.group_id,
                    sort_order: host.sort_order,
                    connection: sync::Connection {
                        address: host.address,
                        port: host.port,
                        username: host.username,
                        jump_host_id: host.jump_host_id,
                        shared_key_id: match &host.auth {
                            AuthMethod::Credential { id } => key_ids.get(id).cloned(),
                            AuthMethod::PendingSyncedKey { id } => Some(id.clone()),
                            _ => None,
                        },
                        shared_key_name: match host.auth {
                            AuthMethod::Credential { id } if key_ids.contains_key(&id) => None,
                            AuthMethod::Credential { id } => shared_keys.get(&id).cloned(),
                            AuthMethod::PendingSharedKey { name, .. } => Some(name),
                            _ => None,
                        },
                    },
                    bookmarks,
                },
            );
        }
        Ok(snapshot)
    }

    /// Compare and apply under one database transaction so a local save made
    /// during a network request can never be overwritten by the earlier read.
    pub fn apply_sync_snapshot(
        &self,
        expected: &crate::sync::Snapshot,
        next: &crate::sync::Snapshot,
    ) -> Result<bool> {
        self.apply_sync(expected, next, None)
    }

    // Update the encrypted common ancestor and local records in one transaction.
    pub fn apply_sync(
        &self,
        expected: &crate::sync::Snapshot,
        next: &crate::sync::Snapshot,
        baseline: Option<(&str, Option<&[u8]>, &[u8])>,
    ) -> Result<bool> {
        next.validate()?;
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if Self::read_sync_snapshot(&tx)? != *expected {
            return Ok(false);
        }
        if let Some((source, previous, envelope)) = baseline {
            let saved: Option<Vec<u8>> = tx
                .query_row(
                    "SELECT envelope FROM sync_baselines WHERE source=?1",
                    [source],
                    |row| row.get(0),
                )
                .optional()?;
            if saved.as_deref() != previous {
                return Ok(false);
            }
            if previous != Some(envelope) {
                tx.execute(
                    "INSERT INTO sync_baselines(source,envelope) VALUES (?1,?2)
                     ON CONFLICT(source) DO UPDATE SET envelope=excluded.envelope",
                    rusqlite::params![source, envelope],
                )?;
            }
        }
        let old_hosts = Self::read_hosts(&tx)?;
        let bindings: HashMap<_, _> = old_hosts
            .iter()
            .map(|host| (&host.id, &host.auth))
            .collect();
        let mut old_forwards = HashMap::new();
        for host in &old_hosts {
            for rule in Self::read_forward_rules(&tx, &host.id)? {
                old_forwards.insert(rule.id, rule.enabled);
            }
        }
        for group in next.groups.values() {
            tx.execute(
                "INSERT INTO groups (id,name,parent_id,sort_order) VALUES (?1,?2,NULL,?3)
                 ON CONFLICT(id) DO UPDATE SET name=excluded.name,sort_order=excluded.sort_order",
                rusqlite::params![group.id, group.name, group.sort_order],
            )?;
        }
        for group in next.groups.values() {
            tx.execute(
                "UPDATE groups SET parent_id=?1 WHERE id=?2",
                rusqlite::params![group.parent_id, group.id],
            )?;
        }
        let key_bindings = Self::apply_shared_keys(&tx, &next.shared_keys)?;
        let mut written = Vec::new();
        for (id, host) in &next.hosts {
            let old = expected.hosts.get(id);
            let same_endpoint =
                old.is_some_and(|old| old.connection.same_endpoint(&host.connection));
            let same_shared_key = old.is_some_and(|old| {
                old.connection.shared_key_name == host.connection.shared_key_name
                    && old.connection.shared_key_id == host.connection.shared_key_id
            });
            let auth = if same_endpoint && same_shared_key {
                match (bindings[id], &host.connection.shared_key_id) {
                    (AuthMethod::Credential { .. }, Some(key)) => AuthMethod::Credential {
                        id: key_bindings[key].clone(),
                    },
                    (binding, _) => binding.clone(),
                }
            } else if let Some(key) = &host.connection.shared_key_id {
                if old.is_none() || same_endpoint {
                    AuthMethod::Credential {
                        id: key_bindings[key].clone(),
                    }
                } else {
                    AuthMethod::PendingSyncedKey { id: key.clone() }
                }
            } else if let Some(name) = &host.connection.shared_key_name {
                AuthMethod::PendingSharedKey {
                    name: name.clone(),
                    // Retargeting an existing connection requires explicit local selection.
                    allow_auto_bind: old.is_none() || same_endpoint,
                }
            } else {
                AuthMethod::Key {
                    path: String::new(),
                }
            };
            let mut entry = Host {
                id: id.clone(),
                name: host.name.clone(),
                http_alias: host.http_alias.clone(),
                notes: host.notes.clone(),
                icon_override: host.icon_override.clone(),
                group_id: host.group_id.clone(),
                address: host.connection.address.clone(),
                port: host.connection.port,
                username: host.connection.username.clone(),
                auth,
                sort_order: host.sort_order,
                jump_host_id: host.connection.jump_host_id.clone(),
            };
            if same_endpoint {
                Self::write_host(&tx, &entry)?;
            } else {
                let jump = entry.jump_host_id.take();
                Self::write_host(&tx, &entry)?;
                entry.jump_host_id = jump;
                written.push(entry);
            }
            if old.is_none_or(|old| old.bookmarks != host.bookmarks) {
                tx.execute("DELETE FROM directory_bookmarks WHERE host_id=?1", [id])?;
                for path in &host.bookmarks {
                    Self::write_directory_bookmark(&tx, id, path)?;
                }
            }
        }
        for host in written {
            Self::write_host(&tx, &host)?;
        }
        for (id, forward) in &next.forwards {
            if expected.forwards.get(id) != Some(forward) {
                tx.execute("DELETE FROM forward_rules WHERE id=?1", [id])?;
                Self::write_forward_rule(
                    &tx,
                    &ForwardRule {
                        id: id.clone(),
                        name: forward.name.clone(),
                        host_id: forward.host_id.clone(),
                        direction: forward.direction,
                        listen_host: forward.listen_host.clone(),
                        listen_port: forward.listen_port,
                        target_host: forward.target_host.clone(),
                        target_port: forward.target_port,
                        enabled: false,
                    },
                )?;
            }
        }
        for id in old_forwards
            .keys()
            .filter(|id| !next.forwards.contains_key(*id))
        {
            tx.execute("DELETE FROM forward_rules WHERE id=?1", [id])?;
        }
        for id in expected
            .hosts
            .keys()
            .filter(|id| !next.hosts.contains_key(*id))
        {
            tx.execute("DELETE FROM hosts WHERE id=?1", [id])?;
        }
        for id in expected
            .groups
            .keys()
            .filter(|id| !next.groups.contains_key(*id))
        {
            tx.execute("DELETE FROM groups WHERE id=?1", [id])?;
        }
        tx.execute(
            "DELETE FROM credentials WHERE kind = 'key' AND key_path = ''
             AND sync_key_id IS NOT NULL AND sync_key_id NOT IN (SELECT id FROM sync_shared_keys)
             AND id NOT IN (SELECT auth_ref FROM hosts WHERE auth_kind = 'credential')",
            [],
        )?;
        tx.execute(
            "DELETE FROM credentials WHERE kind='key' AND key_path='' AND sync_key_id IS NOT NULL
             AND id NOT IN (SELECT auth_ref FROM hosts WHERE auth_kind='credential')
             AND EXISTS (SELECT 1 FROM credentials AS configured
                WHERE configured.sync_key_id=credentials.sync_key_id AND configured.key_path<>'')",
            [],
        )?;
        Self::write_favorites(&tx, &next.favorites)?;
        Self::bind_available_shared_keys(&tx)?;
        tx.commit()?;
        Ok(true)
    }

    fn apply_shared_keys(
        conn: &Connection,
        keys: &std::collections::BTreeMap<String, crate::sync::SharedKey>,
    ) -> Result<HashMap<String, String>> {
        conn.execute("DELETE FROM sync_shared_keys", [])?;
        let mut bindings = HashMap::new();
        for (key, record) in keys {
            conn.execute(
                "INSERT INTO sync_shared_keys VALUES (?1, ?2)",
                [key, &record.name],
            )?;
            let local = Self::key_binding(conn, key, &record.name)?
                .unwrap_or_else(|| format!("sync-key-{key}"));
            conn.execute(
                "INSERT INTO credentials(id,name,kind,key_path,sync_key_id) VALUES (?1,?2,'key','',?3)
                 ON CONFLICT(id) DO UPDATE SET name=excluded.name",
                [&local, &record.name, key],
            )?;
            bindings.insert(key.clone(), local);
        }
        Ok(bindings)
    }

    fn key_binding(conn: &Connection, key: &str, name: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension as _;
        Ok(conn
            .query_row(
                "SELECT id FROM credentials WHERE kind='key' AND sync_key_id=?1
             ORDER BY (key_path <> '') DESC, (name = ?2) DESC, id LIMIT 1",
                [key, name],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn connection_backup(&self) -> Result<ConnectionBackup> {
        let groups = self.groups()?;
        let mut hosts = self.hosts()?;
        let mut forwards = Vec::new();
        let mut directory_bookmarks = Vec::new();
        for host in &mut hosts {
            directory_bookmarks.extend(self.backup_directory_bookmarks(&host.id)?);
            forwards.extend(self.forward_rules(&host.id)?);
            host.auth = portable_auth(&host.auth);
        }
        Ok(ConnectionBackup {
            version: 1,
            groups,
            hosts,
            forwards,
            directory_bookmarks,
        })
    }

    pub fn host_backup(&self, id: &str) -> Result<ConnectionBackup> {
        let mut host = self.host(id)?.context("host not found")?;
        host.auth = portable_auth(&host.auth);
        host.group_id = None;
        host.jump_host_id = None;
        Ok(ConnectionBackup {
            version: 1,
            groups: Vec::new(),
            hosts: vec![host],
            forwards: self.forward_rules(id)?,
            directory_bookmarks: self.backup_directory_bookmarks(id)?,
        })
    }

    pub fn selected_backup(&self, ids: &HashSet<String>) -> Result<ConnectionBackup> {
        let mut backup = self.connection_backup()?;
        backup.hosts.retain(|h| ids.contains(&h.id));
        anyhow::ensure!(
            !ids.is_empty() && backup.hosts.len() == ids.len(),
            "invalid host selection"
        );
        let mut groups = HashSet::new();
        for host in &mut backup.hosts {
            if host
                .jump_host_id
                .as_ref()
                .is_some_and(|id| !ids.contains(id))
            {
                host.jump_host_id = None;
            }
            let mut parent = host.group_id.as_ref();
            while let Some(id) = parent {
                if !groups.insert(id.clone()) {
                    break;
                }
                parent = backup
                    .groups
                    .iter()
                    .find(|g| &g.id == id)
                    .and_then(|g| g.parent_id.as_ref());
            }
        }
        backup.groups.retain(|g| groups.contains(&g.id));
        backup.forwards.retain(|r| ids.contains(&r.host_id));
        backup
            .directory_bookmarks
            .retain(|b| ids.contains(&b.host_id));
        Ok(backup)
    }

    pub fn group_backup(&self, root: &str) -> Result<ConnectionBackup> {
        let mut backup = self.connection_backup()?;
        anyhow::ensure!(
            backup.groups.iter().any(|group| group.id == root),
            "group not found"
        );
        let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
        for group in &backup.groups {
            if let Some(parent) = group.parent_id.as_deref() {
                children.entry(parent).or_default().push(&group.id);
            }
        }
        let mut pending = vec![root];
        let mut included = HashSet::new();
        while let Some(id) = pending.pop() {
            if included.insert(id.to_owned())
                && let Some(children) = children.get(id)
            {
                pending.extend(children);
            }
        }
        backup.groups.retain(|group| included.contains(&group.id));
        backup
            .groups
            .iter_mut()
            .filter(|group| group.id == root)
            .for_each(|group| group.parent_id = None);
        backup.hosts.retain(|host| {
            host.group_id
                .as_ref()
                .is_some_and(|group| included.contains(group))
        });
        let hosts: HashSet<_> = backup.hosts.iter().map(|host| host.id.clone()).collect();
        for host in &mut backup.hosts {
            if host
                .jump_host_id
                .as_ref()
                .is_some_and(|jump| !hosts.contains(jump))
            {
                host.jump_host_id = None;
            }
        }
        backup.forwards.retain(|rule| hosts.contains(&rule.host_id));
        backup
            .directory_bookmarks
            .retain(|bookmark| hosts.contains(&bookmark.host_id));
        Ok(backup)
    }

    pub fn import_connections(&self, backup: ConnectionBackup) -> Result<usize> {
        self.import_connections_into(backup, None)
    }

    pub fn import_connections_into(
        &self,
        backup: ConnectionBackup,
        destination: Option<&str>,
    ) -> Result<usize> {
        self.restore_into(backup, destination, None, true)
    }

    pub fn restore_into(
        &self,
        mut backup: ConnectionBackup,
        destination: Option<&str>,
        new_name: Option<&str>,
        preserve: bool,
    ) -> Result<usize> {
        if !preserve {
            backup.groups.clear();
            for host in &mut backup.hosts {
                host.group_id = None;
            }
        }
        anyhow::ensure!(backup.version == 1, "unsupported connection backup version");
        let groups = remap_links(
            backup
                .groups
                .iter()
                .map(|g| (g.id.as_str(), g.parent_id.as_deref())),
        )?;
        let hosts = remap_links(
            backup
                .hosts
                .iter()
                .map(|h| (h.id.as_str(), h.jump_host_id.as_deref())),
        )?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let target = Self::resolve_destination(&tx, destination, new_name)?;
        let destination = target.as_deref();
        tx.pragma_update(None, "defer_foreign_keys", true)?;
        for group in &backup.groups {
            tx.execute(
                "INSERT INTO groups (id, name, parent_id, sort_order) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![
                    groups[&group.id],
                    group.name,
                    group
                        .parent_id
                        .as_ref()
                        .map(|id| groups[id].as_str())
                        .or(destination),
                    group.sort_order
                ],
            )?;
        }
        for host in &mut backup.hosts {
            host.id = hosts[&host.id].clone();
            host.group_id = host
                .group_id
                .as_ref()
                .map(|id| {
                    groups
                        .get(id)
                        .cloned()
                        .context("connection references a missing group")
                })
                .transpose()?
                .or_else(|| destination.map(str::to_owned));
            host.auth = portable_auth(&host.auth);
            let jump = host.jump_host_id.take().map(|id| hosts[&id].clone());
            Self::write_host(&tx, host)?;
            host.jump_host_id = jump;
        }
        for host in &backup.hosts {
            if host.jump_host_id.is_some() {
                Self::write_host(&tx, host)?;
            }
        }
        for mut rule in backup.forwards {
            rule.host_id = hosts
                .get(&rule.host_id)
                .cloned()
                .context("forwarding rule references a missing host")?;
            rule.id = crate::new_id();
            Self::write_forward_rule(&tx, &rule)?;
        }
        for bookmark in backup.directory_bookmarks {
            let host_id = hosts
                .get(&bookmark.host_id)
                .context("bookmark references a missing host")?;
            Self::write_directory_bookmark(&tx, host_id, &bookmark.path)?;
        }
        tx.commit()?;
        Ok(backup.hosts.len())
    }

    pub fn move_host(&self, id: &str, group_id: Option<&str>) -> Result<()> {
        self.move_hosts(&[id.to_owned()], group_id, None)
            .map(|_| ())
    }

    pub fn move_hosts(
        &self,
        ids: &[String],
        parent: Option<&str>,
        new_name: Option<&str>,
    ) -> Result<usize> {
        anyhow::ensure!(!ids.is_empty(), "No hosts selected");
        self.syncable_change(|conn| {
            let target = Self::resolve_destination(conn, parent, new_name)?;
            let mut order = next_sort_order(conn, "hosts", target.as_deref(), "group_id")?;
            let mut count = 0;
            for id in ids {
                let current: Option<String> =
                    conn.query_row("SELECT group_id FROM hosts WHERE id=?1", [id], |r| r.get(0))?;
                if current == target {
                    continue;
                }
                conn.execute(
                    "UPDATE hosts SET group_id=?1, sort_order=?2 WHERE id=?3",
                    rusqlite::params![target, order, id],
                )?;
                order += 1;
                count += 1;
            }
            Ok(count)
        })
    }

    pub fn place_host(&self, id: &str, anchor: &str, after: bool) -> Result<()> {
        self.syncable_change(|conn| {
            let group: Option<String> = conn.query_row(
                "SELECT group_id FROM hosts WHERE id = ?1",
                [anchor],
                |row| row.get(0),
            )?;
            place_sibling(
                conn,
                "hosts",
                "group_id",
                group.as_deref(),
                id,
                anchor,
                after,
            )
        })
    }

    pub fn delete_host(&self, id: &str) -> Result<()> {
        self.syncable_change(|conn| {
            conn.execute("DELETE FROM hosts WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    /// Commit the selected client sessions and their folders as one sync change.
    pub fn import_sessions(&self, sessions: &[(Host, Vec<String>)]) -> Result<usize> {
        self.import_sessions_into(sessions, None, None)
    }

    pub fn import_sessions_into(
        &self,
        sessions: &[(Host, Vec<String>)],
        parent: Option<&str>,
        new_name: Option<&str>,
    ) -> Result<usize> {
        self.syncable_change(|conn| {
            let mut groups = Self::read_groups(conn)?;
            let existing = Self::read_hosts(conn)?;
            let mut seen: HashSet<_> = existing
                .iter()
                .map(|h| (h.address.to_lowercase(), h.port, h.username.clone()))
                .collect();
            let mut ids: HashSet<_> = existing.into_iter().map(|h| h.id).collect();
            let mut rows = Vec::new();
            for (session, path) in sessions {
                if !seen.insert((
                    session.address.to_lowercase(),
                    session.port,
                    session.username.clone(),
                )) {
                    continue;
                }
                anyhow::ensure!(ids.insert(session.id.clone()), "Duplicate host identifier");
                rows.push((session, path));
            }
            if rows.is_empty() {
                return Ok(0);
            }
            let target = Self::resolve_destination(conn, parent, new_name)?;
            let mut jumps = Vec::new();
            for (session, path) in &rows {
                let mut parent = target.clone();
                for name in path.iter() {
                    if let Some(group) = groups
                        .iter()
                        .find(|g| &g.name == name && g.parent_id == parent)
                    {
                        parent = Some(group.id.clone());
                    } else {
                        let group = Self::insert_group(conn, name, parent.as_deref())?;
                        parent = Some(group.id.clone());
                        groups.push(group);
                    }
                }
                let mut host = (**session).clone();
                host.sort_order = next_sort_order(conn, "hosts", parent.as_deref(), "group_id")?;
                host.group_id = parent;
                let jump = host.jump_host_id.take();
                Self::write_host(conn, &host)?;
                if jump.is_some() {
                    host.jump_host_id = jump;
                    jumps.push(host);
                }
            }
            for host in jumps {
                Self::write_host(conn, &host)?;
            }
            Ok(rows.len())
        })
    }

    pub fn next_host_sort_order(&self, group_id: Option<&str>) -> Result<i64> {
        let conn = self.conn();
        next_sort_order(&conn, "hosts", group_id, "group_id")
    }

    // Forward rules

    /// Match literal text across hosts without issuing one query per host.
    pub fn matching_forward_rules(&self, query: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT host_id, id FROM forward_rules
             WHERE instr(lower(name || ' ' || listen_host || ':' || listen_port || ' ' ||
                         target_host || ':' || target_port || ' ' || direction), lower(?1)) > 0",
        )?;
        let rows = stmt.query_map([query], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn forward_rules(&self, host_id: &str) -> Result<Vec<ForwardRule>> {
        Self::read_forward_rules(&self.conn(), host_id)
    }

    pub fn all_forward_rules(&self) -> Result<Vec<ForwardRule>> {
        Self::query_forward_rules(&self.conn(), None)
    }

    fn read_forward_rules(conn: &Connection, host_id: &str) -> Result<Vec<ForwardRule>> {
        Self::query_forward_rules(conn, Some(host_id))
    }

    fn query_forward_rules(conn: &Connection, host_id: Option<&str>) -> Result<Vec<ForwardRule>> {
        let mut stmt = conn.prepare(
            "SELECT id, host_id, direction, listen_host, listen_port, target_host, target_port, enabled, name
             FROM forward_rules WHERE ?1 IS NULL OR host_id = ?1 ORDER BY rowid",
        )?;
        let rows = stmt.query_map([host_id], |row| {
            let direction: String = row.get(2)?;
            Ok(ForwardRule {
                id: row.get(0)?,
                name: row.get(8)?,
                host_id: row.get(1)?,
                direction: match direction.as_str() {
                    "http" => ForwardDirection::Http,
                    "local" => ForwardDirection::Local,
                    "remote" => ForwardDirection::Remote,
                    "dynamic" => ForwardDirection::Dynamic,
                    other => panic!("unknown forward direction {other}"),
                },
                listen_host: row.get(3)?,
                listen_port: row.get::<_, i64>(4)? as u16,
                target_host: row.get(5)?,
                target_port: row.get::<_, i64>(6)? as u16,
                enabled: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn save_forward_rule(&self, rule: &ForwardRule) -> Result<()> {
        self.syncable_change(|conn| Self::write_forward_rule(conn, rule))
    }

    fn write_forward_rule(conn: &Connection, rule: &ForwardRule) -> Result<()> {
        anyhow::ensure!(
            rule.direction == ForwardDirection::Http || rule.listen_port > 0,
            "listen port must be between 1 and 65535"
        );
        anyhow::ensure!(
            rule.direction == ForwardDirection::Dynamic || rule.target_port > 0,
            "target port must be between 1 and 65535"
        );
        anyhow::ensure!(
            rule.direction == ForwardDirection::Dynamic || !rule.target_host.trim().is_empty(),
            "target host must not be empty"
        );
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM hosts WHERE id = ?1)",
            [&rule.host_id],
            |row| row.get(0),
        )?;
        anyhow::ensure!(exists, "host {} not found", rule.host_id);
        let direction = match rule.direction {
            ForwardDirection::Http => "http",
            ForwardDirection::Local => "local",
            ForwardDirection::Remote => "remote",
            ForwardDirection::Dynamic => "dynamic",
        };
        conn.execute(
            "INSERT INTO forward_rules (id, host_id, direction, listen_host, listen_port, target_host, target_port, enabled, name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                direction = excluded.direction, listen_host = excluded.listen_host,
                listen_port = excluded.listen_port, target_host = excluded.target_host,
                target_port = excluded.target_port, enabled = excluded.enabled, name = excluded.name",
            rusqlite::params![
                rule.id, rule.host_id, direction, rule.listen_host, rule.listen_port as i64,
                rule.target_host, rule.target_port as i64, rule.enabled, rule.name
            ],
        )?;
        Ok(())
    }

    pub fn delete_forward_rule(&self, id: &str) -> Result<()> {
        self.syncable_change(|conn| {
            conn.execute("DELETE FROM forward_rules WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    // Credentials

    pub fn place_credential(&self, id: &str, anchor: &str, after: bool) -> Result<()> {
        if id == anchor {
            return Ok(());
        }
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut ids: Vec<_> = Self::read_credentials(&tx)?
            .into_iter()
            .map(|credential| credential.id)
            .collect();
        let source = ids
            .iter()
            .position(|candidate| candidate == id)
            .context("dragged credential no longer exists")?;
        let moved = ids.remove(source);
        let target = ids
            .iter()
            .position(|candidate| candidate == anchor)
            .context("target credential no longer exists")?;
        ids.insert(target + usize::from(after), moved);
        {
            let mut update = tx.prepare(
                "INSERT INTO credential_order (credential_id, position) VALUES (?1, ?2)
                 ON CONFLICT(credential_id) DO UPDATE SET position=excluded.position",
            )?;
            for (position, id) in ids.iter().enumerate() {
                update.execute(rusqlite::params![id, position as i64])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn credentials(&self) -> Result<Vec<Credential>> {
        Self::read_credentials(&self.conn())
    }

    fn read_credentials(conn: &Connection) -> Result<Vec<Credential>> {
        let mut stmt = conn.prepare(
            "SELECT id, name, kind, key_path FROM credentials
                 LEFT JOIN credential_order ON credential_id = id
                 ORDER BY position IS NULL, position, name, id",
        )?;
        let rows = stmt.query_map([], |row| {
            let kind: String = row.get(2)?;
            let key_path: String = row.get(3)?;
            Ok(Credential {
                id: row.get(0)?,
                name: row.get(1)?,
                kind: match kind.as_str() {
                    "password" => CredentialKind::Password,
                    "key" => CredentialKind::Key { path: key_path },
                    "agent" => CredentialKind::Agent,
                    other => panic!("unknown credential kind {other}"),
                },
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn credential_sync_key_id(&self, id: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension as _;
        Ok(self
            .conn()
            .query_row(
                "SELECT sync_key_id FROM credentials WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    pub fn register_credential_key_id(&self, credential: &Credential, key_id: &str) -> Result<()> {
        let CredentialKind::Key { path } = &credential.kind else {
            return Ok(());
        };
        anyhow::ensure!(crate::sync::valid_key_id(key_id), "invalid shared key ID");
        self.syncable_change(|conn| {
            let changed = conn.execute(
                "UPDATE credentials SET sync_key_id=?1 WHERE id=?2 AND name=?3
                 AND kind='key' AND key_path=?4 AND sync_key_id IS NULL",
                [key_id, &credential.id, &credential.name, path],
            )?;
            if changed != 0 {
                conn.execute(
                    "INSERT OR IGNORE INTO sync_shared_keys VALUES (?1,?2)",
                    [key_id, &credential.name],
                )?;
            }
            Ok(())
        })
    }

    pub fn save_credential(&self, credential: &Credential) -> Result<()> {
        self.save_credential_with_key_id(credential, None)
    }

    pub fn save_credential_with_key_id(
        &self,
        credential: &Credential,
        key_id: Option<&str>,
    ) -> Result<()> {
        anyhow::ensure!(
            !credential.name.trim().is_empty(),
            "credential name must not be empty"
        );
        let (kind, key_path) = match &credential.kind {
            CredentialKind::Password => ("password", String::new()),
            CredentialKind::Key { path } => ("key", path.clone()),
            CredentialKind::Agent => ("agent", String::new()),
        };
        self.syncable_change(|conn| {
            use rusqlite::OptionalExtension as _;
            let previous: Option<String> = conn.query_row(
                "SELECT sync_key_id FROM credentials WHERE id=?1", [&credential.id], |row| row.get(0)
            ).optional()?.flatten();
            if let Some(previous) = &previous {
                anyhow::ensure!(key_id == Some(previous), "shared key fingerprint does not match");
            }
            if let Some(key_id) = key_id {
                anyhow::ensure!(crate::sync::valid_key_id(key_id) && kind == "key", "invalid shared key");
                conn.execute(
                    "INSERT INTO sync_shared_keys VALUES (?1,?2)
                     ON CONFLICT(id) DO UPDATE SET name=excluded.name",
                    [key_id, &credential.name],
                )?;
            }
            conn.execute(
                "INSERT INTO credentials (id, name, kind, key_path, sync_key_id) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, kind = excluded.kind, key_path = excluded.key_path, sync_key_id = excluded.sync_key_id",
                rusqlite::params![credential.id, credential.name, kind, key_path, key_id],
            )?;
            if let Some(key_id) = key_id {
                let placeholder = format!("sync-key-{key_id}");
                if placeholder != credential.id {
                    conn.execute(
                        "UPDATE hosts SET auth_ref=?1 WHERE auth_kind='credential' AND auth_ref=?2
                         AND EXISTS (SELECT 1 FROM credentials WHERE id=?2 AND key_path='')",
                        [&credential.id, &placeholder],
                    )?;
                    conn.execute("DELETE FROM credentials WHERE id=?1 AND key_path=''", [&placeholder])?;
                }
            }
            Self::bind_available_shared_keys(conn)
        })
    }

    fn bind_available_shared_keys(conn: &Connection) -> Result<()> {
        conn.execute(
            "WITH unique_keys AS (
                 SELECT name, MIN(id) AS id FROM credentials WHERE kind = 'key'
                 GROUP BY name HAVING COUNT(*) = 1 AND MIN(length(trim(key_path))) > 0
             )
             UPDATE hosts SET auth_kind = 'credential',
                 auth_ref = (SELECT id FROM unique_keys WHERE name = hosts.auth_ref)
             WHERE auth_kind = 'sync_key'
                 AND EXISTS (SELECT 1 FROM unique_keys WHERE name = hosts.auth_ref)",
            [],
        )?;
        Ok(())
    }

    /// Delete a credential only when no saved host references it.
    pub fn delete_credential(&self, id: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let in_use: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM hosts WHERE
                (auth_kind = 'credential' AND auth_ref = ?1) OR
                (auth_kind = 'sync_key_id_review' AND auth_ref =
                    (SELECT sync_key_id FROM credentials WHERE id=?1)))",
            [id],
            |row| row.get(0),
        )?;
        anyhow::ensure!(!in_use, "credential is in use");
        tx.execute(
            "DELETE FROM sync_shared_keys WHERE id=(SELECT sync_key_id FROM credentials WHERE id=?1)
             AND NOT EXISTS (SELECT 1 FROM credentials AS other JOIN credentials AS chosen
                 ON chosen.sync_key_id=other.sync_key_id WHERE chosen.id=?1 AND other.id<>?1)
             AND NOT EXISTS (SELECT 1 FROM hosts WHERE auth_kind='sync_key_id_review'
                 AND auth_ref=(SELECT sync_key_id FROM credentials WHERE id=?1))",
            [id],
        )?;
        tx.execute("DELETE FROM credentials WHERE id = ?1", [id])?;
        Self::bind_available_shared_keys(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn hosts_using_credential(&self, id: &str) -> Result<Vec<Host>> {
        Ok(self
            .hosts()?
            .into_iter()
            .filter(|h| matches!(&h.auth, AuthMethod::Credential { id: cid } if cid == id))
            .collect())
    }
}

fn portable_auth(auth: &AuthMethod) -> AuthMethod {
    match auth {
        AuthMethod::None => AuthMethod::None,
        _ => AuthMethod::Password,
    }
}

fn remap_links<'a>(
    entries: impl Iterator<Item = (&'a str, Option<&'a str>)>,
) -> Result<HashMap<String, String>> {
    let mut links = HashMap::new();
    for (id, parent) in entries {
        anyhow::ensure!(
            links.insert(id, parent).is_none(),
            "duplicate connection backup entry"
        );
    }
    let mut checked = HashSet::new();
    for &id in links.keys() {
        let mut path = HashSet::new();
        let mut current = Some(id);
        while let Some(id) = current {
            if checked.contains(id) {
                break;
            }
            anyhow::ensure!(path.insert(id), "circular connection backup reference");
            current = *links
                .get(id)
                .context("missing connection backup reference")?;
        }
        checked.extend(path);
    }
    Ok(links
        .into_keys()
        .map(|id| (id.to_owned(), crate::new_id()))
        .collect())
}

fn encode_auth(auth: &AuthMethod) -> (&'static str, String) {
    match auth {
        AuthMethod::PendingSyncedKey { id } => ("sync_key_id_review", id.clone()),
        AuthMethod::Password => ("password", String::new()),
        AuthMethod::None => ("none", String::new()),
        AuthMethod::Key { path } => ("key", path.clone()),
        AuthMethod::Credential { id } => ("credential", id.clone()),
        AuthMethod::PendingSharedKey {
            name,
            allow_auto_bind,
        } => (
            if *allow_auto_bind {
                "sync_key"
            } else {
                "sync_key_review"
            },
            name.clone(),
        ),
    }
}

fn decode_auth(kind: &str, reference: &str) -> AuthMethod {
    match kind {
        "sync_key_id_review" => AuthMethod::PendingSyncedKey {
            id: reference.to_owned(),
        },
        "password" => AuthMethod::Password,
        "none" => AuthMethod::None,
        "key" => AuthMethod::Key {
            path: reference.to_string(),
        },
        "credential" => AuthMethod::Credential {
            id: reference.to_string(),
        },
        "sync_key" | "sync_key_review" => AuthMethod::PendingSharedKey {
            name: reference.to_owned(),
            allow_auto_bind: kind == "sync_key",
        },
        other => panic!("unknown auth kind {other}"),
    }
}

fn place_sibling(
    conn: &Connection,
    table: &str,
    scope_column: &str,
    scope: Option<&str>,
    id: &str,
    anchor: &str,
    after: bool,
) -> Result<()> {
    if id == anchor {
        return Ok(());
    }
    let mut query = conn.prepare(&format!(
        "SELECT id FROM {table} WHERE {scope_column} IS ?1 AND id != ?2
         ORDER BY sort_order, name, id"
    ))?;
    let mut siblings = query
        .query_map(rusqlite::params![scope, id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let index = siblings
        .iter()
        .position(|sibling| sibling == anchor)
        .context("drop target no longer exists")?;
    siblings.insert(index + usize::from(after), id.to_owned());
    let mut update = conn.prepare(&format!(
        "UPDATE {table} SET {scope_column} = ?1, sort_order = ?2
         WHERE id = ?3 AND ({scope_column} IS NOT ?1 OR sort_order != ?2)"
    ))?;
    let exists: bool = conn.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE id = ?1)"),
        [id],
        |row| row.get(0),
    )?;
    anyhow::ensure!(exists, "dragged item no longer exists");
    for (order, sibling) in siblings.iter().enumerate() {
        update.execute(rusqlite::params![scope, order as i64, sibling])?;
    }
    Ok(())
}

fn next_sort_order(
    conn: &Connection,
    table: &str,
    scope: Option<&str>,
    scope_column: &str,
) -> Result<i64> {
    let sql = match scope {
        Some(_) => format!(
            "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM {table} WHERE {scope_column} = ?1"
        ),
        None => format!(
            "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM {table} WHERE {scope_column} IS NULL"
        ),
    };
    let mut stmt = conn.prepare(&sql)?;
    let next = match scope {
        Some(value) => stmt.query_row([value], |row| row.get(0))?,
        None => stmt.query_row([], |row| row.get(0))?,
    };
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    #[test]
    fn manager_export_and_last_connection_are_scoped_to_hosts() {
        let db = store();
        let jump = Host::new("jump", "jump.test", "user");
        db.save_host(&jump).unwrap();
        let mut target = Host::new("target", "target.test", "user");
        target.jump_host_id = Some(jump.id.clone());
        db.save_host(&target).unwrap();
        db.record_recent_host(&target.id).unwrap();
        let times = db.last_connections().unwrap();
        assert_eq!(times.len(), 1);
        assert!(times[&target.id] > 0);
        let backup = db
            .selected_backup(&HashSet::from([target.id.clone()]))
            .unwrap();
        assert_eq!(backup.hosts.len(), 1);
        assert_eq!(backup.hosts[0].id, target.id);
        assert!(backup.hosts[0].jump_host_id.is_none());
    }

    #[test]
    fn sidebar_migrates_and_remembers_monitor_visibility() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sidebar.db");
        let db = Store::open(&path).unwrap();
        db.conn()
            .execute_batch(
                "DROP TABLE sidebar_layout;
            CREATE TABLE sidebar_layout(id INTEGER PRIMARY KEY, sidebar_hidden INTEGER,
                hosts_hidden INTEGER, width INTEGER, monitor_height INTEGER);
            INSERT INTO sidebar_layout VALUES(1,0,0,315,360);",
            )
            .unwrap();
        drop(db);
        let db = Store::open(&path).unwrap();
        let mut layout = db.sidebar_layout().unwrap();
        assert!(!layout.monitor_hidden);
        assert_eq!((layout.width, layout.monitor_height), (315, 360));
        assert!(!layout.process_sort_cpu);
        layout.process_sort_cpu = true;
        layout.monitor_hidden = true;
        db.save_sidebar_layout(layout).unwrap();
        drop(db);
        assert_eq!(
            Store::open(&path).unwrap().sidebar_layout().unwrap(),
            layout
        );
    }

    #[test]
    fn move_batch_is_ordered_and_atomic() {
        let db = store();
        let g = db.create_group("Lab", None).unwrap();
        let target = Some(g.id.as_str());
        let ids: Vec<_> = ["a", "b", "c"]
            .into_iter()
            .map(|n| {
                let h = Host::new(n, n, "test");
                db.save_host(&h).unwrap();
                h.id
            })
            .collect();
        assert!(
            db.move_hosts(&[ids[0].clone(), "missing".into()], target, Some("New"))
                .is_err()
        );
        assert_eq!(db.groups().unwrap().len(), 1);
        assert!(db.hosts().unwrap().iter().all(|h| h.group_id.is_none()));
        db.move_hosts(&ids[..1], target, None).unwrap();
        assert_eq!(
            db.move_hosts(
                &[ids[2].clone(), ids[0].clone(), ids[1].clone()],
                target,
                None
            )
            .unwrap(),
            2
        );
        let mut hosts = db.hosts().unwrap();
        hosts.sort_by_key(|h| h.sort_order);
        assert_eq!(
            hosts.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["a", "c", "b"]
        );
        assert!(hosts.iter().all(|h| h.group_id.as_deref() == target));
    }

    #[test]
    fn import_under_nested_destination() {
        let db = store();
        let g = db.create_group("Lab", None).unwrap();
        let sessions = [
            (Host::new("a", "a", "test"), vec!["child".into()]),
            (Host::new("b", "b", "test"), vec![]),
        ];
        assert_eq!(
            db.import_sessions_into(&sessions, Some(&g.id), Some("New"))
                .unwrap(),
            2
        );
        assert_eq!(
            db.import_sessions_into(&sessions, None, Some("Empty"))
                .unwrap(),
            0
        );
        let groups = db.groups().unwrap();
        assert_eq!(groups.len(), 3);
        let new = groups.iter().find(|v| v.name == "New").unwrap();
        let child = groups.iter().find(|v| v.name == "child").unwrap();
        assert_eq!(new.parent_id.as_ref(), Some(&g.id));
        assert_eq!(child.parent_id.as_ref(), Some(&new.id));
        for h in db.hosts().unwrap() {
            assert_eq!(
                h.group_id.as_ref(),
                Some(if h.name == "a" { &child.id } else { &new.id })
            );
        }
    }

    #[test]
    fn host_systems_follow_host_endpoint_and_lifetime() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("hosts.db");
        let store = Store::open(&database).unwrap();
        let mut host = Host::new("app", "example.test", "user");
        store.save_host(&host).unwrap();
        assert!(
            store
                .remember_host_system(&host, "ubuntu", "Ubuntu 24.04")
                .unwrap()
        );
        let original = host.clone();
        drop(store);
        let store = Store::open(&database).unwrap();

        host.name = "renamed".into();
        store.save_host(&host).unwrap();
        assert_eq!(
            store.host_systems().unwrap().get(&host.id),
            Some(&("ubuntu".into(), "Ubuntu 24.04".into()))
        );

        host.port = 2222;
        store.save_host(&host).unwrap();
        assert!(
            !store
                .remember_host_system(&original, "ubuntu", "Ubuntu 24.04")
                .unwrap()
        );
        assert!(store.host_systems().unwrap().is_empty());

        assert!(
            store
                .remember_host_system(&host, "debian", "Debian 13")
                .unwrap()
        );
        store.delete_host(&host.id).unwrap();
        assert!(store.host_systems().unwrap().is_empty());
    }

    #[test]
    fn directory_bookmarks_are_limited_per_host_and_round_trip_in_backups() {
        let source = store();
        let group = source.create_group("Deploy", None).unwrap();
        let mut host = Host::new("app", "example.test", "user");
        host.group_id = Some(group.id.clone());
        source.save_host(&host).unwrap();
        let other = Host::new("other", "other.test", "user");
        source.save_host(&other).unwrap();
        for index in 0..DIRECTORY_BOOKMARK_LIMIT {
            source
                .add_directory_bookmark(&host.id, &format!("/srv/app {index}"))
                .unwrap();
        }
        source
            .add_directory_bookmark(&host.id, "/srv/app 0")
            .unwrap();
        assert!(source.add_directory_bookmark(&host.id, "/extra").is_err());
        source
            .add_directory_bookmark(&other.id, "/outside")
            .unwrap();
        source
            .remove_directory_bookmark(&host.id, "/srv/app 1")
            .unwrap();
        source.add_directory_bookmark(&host.id, "/extra").unwrap();
        let expected = source.directory_bookmarks(&host.id).unwrap();

        for backup in [
            source.host_backup(&host.id).unwrap(),
            source.group_backup(&group.id).unwrap(),
            source.connection_backup().unwrap(),
        ] {
            let target = store();
            target.import_connections(backup).unwrap();
            let imported = target
                .hosts()
                .unwrap()
                .into_iter()
                .find(|item| item.name == host.name)
                .unwrap();
            assert_ne!(imported.id, host.id);
            assert_eq!(target.directory_bookmarks(&imported.id).unwrap(), expected);
            target.delete_host(&imported.id).unwrap();
            assert!(target.directory_bookmarks(&imported.id).unwrap().is_empty());
        }
    }

    #[test]
    fn group_backup_preserves_the_subtree_when_imported_into_another_group() {
        let source = store();
        let parent = source.create_group("Parent", None).unwrap();
        let root = source.create_group("Exported", Some(&parent.id)).unwrap();
        let nested = source.create_group("Nested", Some(&root.id)).unwrap();
        let outside = Host::new("outside", "outside.test", "user");
        source.save_host(&outside).unwrap();
        let mut host = Host::new("inside", "inside.test", "user");
        host.group_id = Some(nested.id);
        host.jump_host_id = Some(outside.id);
        source.save_host(&host).unwrap();

        let backup = source.group_backup(&root.id).unwrap();
        assert_eq!(backup.hosts.len(), 1);
        assert_eq!(backup.groups.len(), 2);
        let destination = store();
        let target = destination.create_group("Target", None).unwrap();
        assert_eq!(
            destination
                .import_connections_into(backup, Some(&target.id),)
                .unwrap(),
            1
        );
        let groups = destination.groups().unwrap();
        let imported_root = groups
            .iter()
            .find(|group| group.name == "Exported")
            .unwrap();
        let imported_nested = groups.iter().find(|group| group.name == "Nested").unwrap();
        assert_eq!(imported_root.parent_id.as_deref(), Some(target.id.as_str()));
        assert_eq!(
            imported_nested.parent_id.as_deref(),
            Some(imported_root.id.as_str())
        );
        let hosts = destination.hosts().unwrap();
        assert_eq!(hosts[0].name, "inside");
        assert_eq!(
            hosts[0].group_id.as_deref(),
            Some(imported_nested.id.as_str())
        );
        assert!(hosts[0].jump_host_id.is_none());
    }

    #[test]
    fn connection_copies_and_backups_exclude_auth_references() {
        let source = Store::open_in_memory().unwrap();
        let group = source.create_group("Production", None).unwrap();
        let jump = Host::new("Gateway", "gateway.example", "deploy");
        source.save_host(&jump).unwrap();
        let mut host = Host::new("Server", "server.example", "deploy");
        host.auth = AuthMethod::Key {
            path: "/private/key".into(),
        };
        host.group_id = Some(group.id);
        host.jump_host_id = Some(jump.id);
        source.save_host(&host).unwrap();

        let copy = source
            .duplicate_connection(&host.id, "Server copy")
            .unwrap();
        assert_ne!(copy.id, host.id);
        assert_eq!(copy.auth, AuthMethod::Password);
        assert_eq!(copy.group_id, host.group_id);
        assert_eq!(copy.jump_host_id, host.jump_host_id);

        let backup = source.connection_backup().unwrap();
        assert!(
            backup
                .hosts
                .iter()
                .all(|host| host.auth == AuthMethod::Password)
        );
        let destination = Store::open_in_memory().unwrap();
        assert_eq!(destination.import_connections(backup).unwrap(), 3);
        let hosts = destination.hosts().unwrap();
        let imported = hosts.iter().find(|host| host.name == "Server").unwrap();
        let imported_jump = hosts.iter().find(|host| host.name == "Gateway").unwrap();
        assert_ne!(imported.id, host.id);
        assert_eq!(imported.jump_host_id.as_ref(), Some(&imported_jump.id));
        assert_eq!(destination.groups().unwrap()[0].name, "Production");
    }

    #[test]
    fn group_crud_and_nesting() {
        let store = store();
        let root = store.create_group("Production", None).unwrap();
        let child = store.create_group("Web", Some(&root.id)).unwrap();
        assert_eq!(store.groups().unwrap().len(), 2);

        let mut renamed = child.clone();
        renamed.name = "Web servers".into();
        store.update_group(&renamed).unwrap();
        assert_eq!(
            store
                .groups()
                .unwrap()
                .iter()
                .find(|g| g.id == child.id)
                .unwrap()
                .name,
            "Web servers"
        );

        store.delete_group(&root.id).unwrap();
        assert!(
            store.groups().unwrap().is_empty(),
            "deleting a group cascades to children"
        );
    }

    #[test]
    fn group_cycle_rejected() {
        let store = store();
        let a = store.create_group("A", None).unwrap();
        let b = store.create_group("B", Some(&a.id)).unwrap();
        let mut moved = a.clone();
        moved.parent_id = Some(b.id.clone());
        assert!(store.update_group(&moved).is_err());
        moved.parent_id = Some(a.id.clone());
        assert!(store.update_group(&moved).is_err());
    }

    #[test]
    fn moving_group_preserves_subtree_and_appends_to_destination() {
        let store = store();
        let source = store.create_group("Source", None).unwrap();
        let nested = store.create_group("Nested", Some(&source.id)).unwrap();
        let destination = store.create_group("Destination", None).unwrap();
        let sibling = store
            .create_group("Sibling", Some(&destination.id))
            .unwrap();
        let mut host = Host::new("web", "example.test", "user");
        host.group_id = Some(nested.id.clone());
        store.save_host(&host).unwrap();

        assert!(store.move_group(&source.id, Some(&source.id)).is_err());
        assert!(store.move_group(&source.id, Some(&nested.id)).is_err());
        store.move_group(&source.id, Some(&destination.id)).unwrap();
        let groups = store.groups().unwrap();
        let moved = groups.iter().find(|group| group.id == source.id).unwrap();
        assert_eq!(moved.parent_id.as_deref(), Some(destination.id.as_str()));
        assert!(moved.sort_order > sibling.sort_order);
        assert!(groups.contains(&nested));
        assert_eq!(
            store.host(&host.id).unwrap().unwrap().group_id,
            Some(nested.id)
        );
        store.move_group(&source.id, None).unwrap();
        let groups = store.groups().unwrap();
        assert!(
            groups
                .iter()
                .any(|group| group.id == source.id && group.parent_id.is_none())
        );
    }

    #[test]
    fn notes_migrate_and_sync_without_changing_existing_connections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts.db");
        let mut host = Host::new("web", "web.example", "deploy");
        {
            let db = Store::open(&path).unwrap();
            db.save_host(&host).unwrap();
            db.conn()
                .execute_batch("ALTER TABLE hosts DROP COLUMN icon_override; ALTER TABLE hosts DROP COLUMN notes; PRAGMA user_version = 8;")
                .unwrap();
        }
        let db = Store::open(&path).unwrap();
        assert_eq!(db.host(&host.id).unwrap().unwrap(), host);
        host.icon_override = Some("fnos".into());
        host.notes = "Production\n运维".into();
        db.save_host(&host).unwrap();
        let replica = store();
        assert!(
            replica
                .apply_sync_snapshot(
                    &replica.sync_snapshot().unwrap(),
                    &db.sync_snapshot().unwrap()
                )
                .unwrap()
        );
        assert_eq!(replica.host(&host.id).unwrap().unwrap().notes, host.notes);
        assert_eq!(
            replica.host(&host.id).unwrap().unwrap().icon_override,
            host.icon_override
        );
    }

    #[test]
    fn host_crud_roundtrip() {
        let store = store();
        let group = store.create_group("Lab", None).unwrap();
        let mut host = Host::new("web-1", "10.0.0.5", "deploy");
        host.group_id = Some(group.id.clone());
        host.notes = "Web server\n生产环境".into();
        host.port = 2222;
        host.auth = AuthMethod::Key {
            path: "/Users/me/.ssh/id_ed25519".into(),
        };
        host.sort_order = store.next_host_sort_order(Some(&group.id)).unwrap();
        store.save_host(&host).unwrap();

        let loaded = store.host(&host.id).unwrap().unwrap();
        assert_eq!(loaded, host);

        host.name = "web-1-renamed".into();
        host.auth = AuthMethod::None;
        store.save_host(&host).unwrap();
        let loaded = store.host(&host.id).unwrap().unwrap();
        assert_eq!(loaded.name, "web-1-renamed");
        assert_eq!(loaded.auth, AuthMethod::None);

        store.delete_host(&host.id).unwrap();
        assert!(store.host(&host.id).unwrap().is_none());
    }

    #[test]
    fn deleting_group_moves_hosts_to_root() {
        let store = store();
        let group = store.create_group("Temp", None).unwrap();
        let mut host = Host::new("h", "example.com", "root");
        host.group_id = Some(group.id.clone());
        store.save_host(&host).unwrap();
        store.delete_group(&group.id).unwrap();
        assert!(store.host(&host.id).unwrap().unwrap().group_id.is_none());
    }

    #[test]
    fn host_validation() {
        let store = store();
        let mut host = Host::new("", "example.com", "root");
        assert!(store.save_host(&host).is_err());
        host.name = "ok".into();
        host.address = " ".into();
        assert!(store.save_host(&host).is_err());
        host.address = "example.com".into();
        host.port = 0;
        assert!(store.save_host(&host).is_err());
        host.port = 22;
        host.group_id = Some("missing".into());
        assert!(store.save_host(&host).is_err());
    }

    #[test]
    fn credential_order_persists_without_changing_sync_data() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("hosts.db");
        let store = Store::open(&path).unwrap();
        let save = |store: &Store, name: &str| {
            store
                .save_credential(&Credential {
                    id: name.into(),
                    name: name.into(),
                    kind: CredentialKind::Agent,
                })
                .unwrap();
        };
        save(&store, "Bravo");
        save(&store, "Alpha");
        let ids = |store: &Store| {
            store
                .credentials()
                .unwrap()
                .into_iter()
                .map(|credential| credential.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&store), ["Alpha", "Bravo"]);
        let snapshot = store.sync_snapshot().unwrap();
        store.place_credential("Bravo", "Alpha", false).unwrap();
        assert_eq!(store.sync_snapshot().unwrap(), snapshot);
        drop(store);
        let reopened = Store::open(&path).unwrap();
        save(&reopened, "Aardvark");
        assert_eq!(ids(&reopened), ["Bravo", "Alpha", "Aardvark"]);
        reopened
            .place_credential("Bravo", "Aardvark", true)
            .unwrap();
        assert_eq!(ids(&reopened), ["Alpha", "Aardvark", "Bravo"]);
    }

    #[test]
    fn credential_crud_and_references() {
        let store = store();
        let cred = Credential {
            id: crate::new_id(),
            name: "Deploy key".into(),
            kind: CredentialKind::Key {
                path: "~/.ssh/deploy".into(),
            },
        };
        store.save_credential(&cred).unwrap();
        assert_eq!(store.credentials().unwrap(), vec![cred.clone()]);

        let mut host = Host::new("h", "example.com", "deploy");
        host.auth = AuthMethod::Credential {
            id: cred.id.clone(),
        };
        store.save_host(&host).unwrap();
        assert_eq!(store.hosts_using_credential(&cred.id).unwrap().len(), 1);

        host.auth = AuthMethod::Credential {
            id: "missing".into(),
        };
        assert!(store.save_host(&host).is_err());

        assert!(store.delete_credential(&cred.id).is_err());
        assert_eq!(store.credentials().unwrap(), vec![cred.clone()]);

        host.auth = AuthMethod::None;
        store.save_host(&host).unwrap();
        store.delete_credential(&cred.id).unwrap();
        assert!(store.credentials().unwrap().is_empty());
    }

    #[test]
    fn sort_orders_increment_per_scope() {
        let store = store();
        let a = store.create_group("A", None).unwrap();
        let b = store.create_group("B", None).unwrap();
        assert_eq!(a.sort_order, 0);
        assert_eq!(b.sort_order, 1);
        let child = store.create_group("A1", Some(&a.id)).unwrap();
        assert_eq!(child.sort_order, 0);

        let mut h1 = Host::new("h1", "a.example", "root");
        h1.sort_order = store.next_host_sort_order(None).unwrap();
        store.save_host(&h1).unwrap();
        let mut h2 = Host::new("h2", "b.example", "root");
        h2.sort_order = store.next_host_sort_order(None).unwrap();
        store.save_host(&h2).unwrap();
        assert_eq!((h1.sort_order, h2.sort_order), (0, 1));
    }

    #[test]
    fn persists_across_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("hosts.db");
        let host = Host::new("h", "example.com", "root");
        {
            let store = Store::open(&path).unwrap();
            store.save_host(&host).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.host(&host.id).unwrap().unwrap(), host);
    }

    #[test]
    fn forward_rule_crud_and_cascade() {
        let store = store();
        let host = Host::new("web-1", "10.0.0.5", "deploy");
        store.save_host(&host).unwrap();
        let rule = ForwardRule {
            name: String::new(),
            id: crate::new_id(),
            host_id: host.id.clone(),
            direction: ForwardDirection::Local,
            listen_host: String::new(),
            listen_port: 8080,
            target_host: "127.0.0.1".into(),
            target_port: 80,
            enabled: true,
        };
        store.save_forward_rule(&rule).unwrap();
        assert_eq!(store.forward_rules(&host.id).unwrap(), vec![rule.clone()]);

        let mut changed = rule.clone();
        changed.direction = ForwardDirection::Remote;
        changed.listen_host = "0.0.0.0".into();
        store.save_forward_rule(&changed).unwrap();
        let loaded = store.forward_rules(&host.id).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].direction, ForwardDirection::Remote);
        changed.direction = ForwardDirection::Dynamic;
        changed.target_host.clear();
        changed.target_port = 0;
        store.save_forward_rule(&changed).unwrap();
        let dynamic = store.forward_rules(&host.id).unwrap();
        assert_eq!(dynamic[0].direction, ForwardDirection::Dynamic);
        assert_eq!(dynamic[0].target_port, 0);

        assert!(loaded[0].enabled);
        changed.enabled = false;
        store.save_forward_rule(&changed).unwrap();
        assert!(!store.forward_rules(&host.id).unwrap()[0].enabled);

        let mut invalid = rule.clone();
        invalid.id = crate::new_id();
        invalid.listen_port = 0;
        assert!(store.save_forward_rule(&invalid).is_err());

        let mut http = rule;
        http.direction = ForwardDirection::Http;
        http.name = "Admin".into();
        http.listen_host = "admin.localhost".into();
        http.listen_port = 0;
        store.save_forward_rule(&http).unwrap();
        assert_eq!(store.forward_rules(&host.id).unwrap(), vec![http]);

        store.delete_host(&host.id).unwrap();
        assert!(
            store.forward_rules(&host.id).unwrap().is_empty(),
            "rules cascade when the host is deleted"
        );
    }

    #[test]
    fn jump_host_reference_validated() {
        let store = store();
        let jump = Host::new("bastion", "bastion.example", "ops");
        store.save_host(&jump).unwrap();
        let mut host = Host::new("internal", "10.1.0.5", "deploy");
        host.jump_host_id = Some(jump.id.clone());
        store.save_host(&host).unwrap();
        assert_eq!(
            store.host(&host.id).unwrap().unwrap().jump_host_id,
            Some(jump.id.clone())
        );

        host.jump_host_id = Some(host.id.clone());
        assert!(store.save_host(&host).is_err(), "self-jump is rejected");
        host.jump_host_id = Some("missing".into());
        assert!(store.save_host(&host).is_err());

        host.jump_host_id = Some(jump.id.clone());
        store.save_host(&host).unwrap();
        store.delete_host(&jump.id).unwrap();
        assert_eq!(
            store.host(&host.id).unwrap().unwrap().jump_host_id,
            None,
            "deleting the jump host clears the reference"
        );
    }

    #[test]
    fn schema_v1_migrates_to_v2() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE groups (
                id TEXT PRIMARY KEY, name TEXT NOT NULL,
                parent_id TEXT REFERENCES groups(id) ON DELETE CASCADE,
                sort_order INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE hosts (
                id TEXT PRIMARY KEY, name TEXT NOT NULL,
                group_id TEXT REFERENCES groups(id) ON DELETE SET NULL,
                address TEXT NOT NULL, port INTEGER NOT NULL DEFAULT 22,
                username TEXT NOT NULL DEFAULT '', auth_kind TEXT NOT NULL,
                auth_ref TEXT NOT NULL DEFAULT '', sort_order INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE credentials (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL,
                key_path TEXT NOT NULL DEFAULT ''
            );
            PRAGMA user_version = 1;",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO hosts (id, name, address, auth_kind) VALUES ('h1', 'old', 'example.com', 'none')",
            [],
        )
        .unwrap();
        let store = Store::from_conn(conn).unwrap();
        let host = store.host("h1").unwrap().unwrap();
        assert_eq!(host.name, "old");
        assert!(host.jump_host_id.is_none());
        assert!(store.forward_rules("h1").unwrap().is_empty());
    }
}
