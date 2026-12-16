//! 持久层：`shell.db`（SQLite）。承载注册表 / 权限表 / 目录授权 / 窗口配置（§10.1）。
//!
//! v0.2 起引入 `PRAGMA user_version` 迁移：
//! - v0（历史库）：`dir_grants` 无 `root_kind` / `host_root`；
//! - v1：`dir_grants` 加两列，新增 `media_handles` / `overlay_prefs` / `hotkey_bindings`；
//! - v2（v0.3）：`apps` 加 `declared_hosts`，新增 `net_hosts` / `downloads`；
//! - v3（v0.3 续）：`downloads` 加续传字段，新增 `net_types`。
//!
//! 迁移前会把库文件复制成 `shell.db.bak-v<old>`（beta 期保险），迁移在单个事务里完成；
//! 失败回滚并保留原文件。

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::model::{
    AppRecord, DirGrant, DownloadRecord, HotkeyBinding, MediaHandle, NetHost, NetType, OverlayPref,
    RemoteMedia, StorageBinding, StorageOverride, WindowPref,
};

/// 当前 schema 版本（写入 `PRAGMA user_version`）。
pub const SCHEMA_VERSION: i64 = 9;

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        // 迁移前先备份：只读探测旧版本号，避免为读版本而触发写入。
        if path.exists() {
            let old = probe_version(path);
            if old < SCHEMA_VERSION {
                backup(path, old);
            }
        }
        let conn = Connection::open(path)
            .with_context(|| format!("打开数据库失败: {}", path.display()))?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        // 主连接写库时若与媒体线程的读连接冲突，最多等 2s 再报错。
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    pub fn version(&self) -> i64 {
        self.conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(-1)
    }

    // ---------- 迁移 ----------

    fn migrate(&self) -> Result<()> {
        let current = self.version();
        if current >= SCHEMA_VERSION {
            return Ok(());
        }
        self.conn.execute_batch("BEGIN IMMEDIATE;")?;
        let result = self.migrate_inner(current);
        match result {
            Ok(()) => {
                self.conn
                    .execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
                self.conn.execute_batch("COMMIT;")?;
                Ok(())
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK;");
                Err(e.context("迁移 shell.db 失败（已回滚）"))
            }
        }
    }

    fn migrate_inner(&self, from: i64) -> Result<()> {
        // 基础表：v0 与 v1 的差别只在 dir_grants 的两列，这里统一按最新形状建。
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS apps (
                app_id            TEXT PRIMARY KEY,
                origin            TEXT NOT NULL,
                start_url         TEXT NOT NULL,
                name              TEXT NOT NULL,
                short_name        TEXT,
                icon_path         TEXT,
                manifest_snapshot TEXT NOT NULL,
                manifest_hash     TEXT NOT NULL,
                declared_perms    TEXT NOT NULL,
                declared_hosts    TEXT NOT NULL DEFAULT '[]',
                created_at        INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS perm_grants (
                app_id TEXT NOT NULL,
                perm   TEXT NOT NULL,
                PRIMARY KEY (app_id, perm),
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS dir_grants (
                grant_id  TEXT PRIMARY KEY,
                app_id    TEXT NOT NULL,
                label     TEXT NOT NULL,
                rel_path  TEXT NOT NULL,
                mode      TEXT NOT NULL,
                source    TEXT NOT NULL,
                root_kind TEXT NOT NULL DEFAULT 'data_root',
                host_root TEXT,
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS window_prefs (
                app_id    TEXT PRIMARY KEY,
                width     INTEGER NOT NULL,
                height    INTEGER NOT NULL,
                x         INTEGER,
                y         INTEGER,
                topmost   INTEGER NOT NULL DEFAULT 0,
                frameless INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS meta (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            -- v1 新增：媒体句柄（R3）
            CREATE TABLE IF NOT EXISTS media_handles (
                media_id   TEXT PRIMARY KEY,
                app_id     TEXT NOT NULL,
                grant_id   TEXT NOT NULL,
                rel_path   TEXT NOT NULL,
                mime       TEXT NOT NULL,
                size       INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                expires_at INTEGER NOT NULL,
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_media_app ON media_handles(app_id, created_at);

            -- v9 新增：远程媒体句柄（URL/headers 模板 + 凭据引用，不存凭据值）
            CREATE TABLE IF NOT EXISTS remote_media (
                media_id   TEXT PRIMARY KEY,
                app_id     TEXT NOT NULL,
                url        TEXT NOT NULL,
                headers    TEXT NOT NULL DEFAULT '[]',
                replace    TEXT NOT NULL DEFAULT '{}',
                mime       TEXT NOT NULL DEFAULT '',
                created_at INTEGER NOT NULL,
                expires_at INTEGER NOT NULL,
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_remote_media_app ON remote_media(app_id, created_at);

            -- v1 新增：浮层窗口偏好（R4）
            CREATE TABLE IF NOT EXISTS overlay_prefs (
                app_id        TEXT NOT NULL,
                name          TEXT NOT NULL,
                x             INTEGER,
                y             INTEGER,
                width         INTEGER NOT NULL DEFAULT 480,
                height        INTEGER NOT NULL DEFAULT 160,
                topmost       INTEGER NOT NULL DEFAULT 0,
                click_through INTEGER NOT NULL DEFAULT 0,
                visible       INTEGER NOT NULL DEFAULT 1,
                PRIMARY KEY (app_id, name),
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );

            -- v1 新增：全局快捷键绑定（R10）
            CREATE TABLE IF NOT EXISTS hotkey_bindings (
                binding_id  TEXT PRIMARY KEY,
                app_id      TEXT NOT NULL,
                accelerator TEXT NOT NULL,
                action      TEXT NOT NULL,
                title       TEXT,
                enabled     INTEGER NOT NULL DEFAULT 1,
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_hotkey_app_acc
                ON hotkey_bindings(app_id, accelerator);

            -- v2 新增：用户运行时批准的网络主机（v0.3 net.hosts.request）
            CREATE TABLE IF NOT EXISTS net_hosts (
                app_id      TEXT NOT NULL,
                host        TEXT NOT NULL,
                port        INTEGER NOT NULL,
                scheme      TEXT NOT NULL,
                approved_at INTEGER NOT NULL,
                PRIMARY KEY (app_id, host, port, scheme),
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );

            -- v2 新增：下载记录（面板历史 / 重启清理 / 卸载级联）
            CREATE TABLE IF NOT EXISTS downloads (
                download_id TEXT PRIMARY KEY,
                app_id      TEXT NOT NULL,
                grant_id    TEXT NOT NULL,
                rel_path    TEXT NOT NULL,
                tmp_rel     TEXT,
                url_host    TEXT NOT NULL,
                url_path    TEXT NOT NULL,
                status      TEXT NOT NULL,
                kind        TEXT,
                mime        TEXT,
                size        INTEGER,
                sha256      TEXT,
                error       TEXT,
                resume_from INTEGER NOT NULL DEFAULT 0,
                total_size  INTEGER,
                etag        TEXT,
                last_modified TEXT,
                created_at  INTEGER NOT NULL,
                finished_at INTEGER,
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_downloads_app ON downloads(app_id, created_at DESC);

            -- v3 新增：用户运行时批准的下载类型
            CREATE TABLE IF NOT EXISTS net_types (
                app_id      TEXT NOT NULL,
                kind        TEXT NOT NULL,
                approved_at INTEGER NOT NULL,
                PRIMARY KEY (app_id, kind),
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );

            -- v4 新增：应用自带扩展的启动参数确认（壳只存 hash，不存路径/参数）
            CREATE TABLE IF NOT EXISTS svc_approvals (
                app_id      TEXT NOT NULL,
                service_id  TEXT NOT NULL,
                spec_hash   TEXT NOT NULL,
                approved_at INTEGER NOT NULL,
                PRIMARY KEY (app_id, service_id),
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );

            -- v6 新增：应用 → 凭据档案的引用（只存档案 id；档案本身在
            -- <DataRoot>/secrets/profiles.json，只有名字，没有值）
            CREATE TABLE IF NOT EXISTS svc_secrets (
                app_id     TEXT NOT NULL,
                purpose    TEXT NOT NULL,
                profile_id TEXT NOT NULL,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (app_id, purpose),
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );

            -- v7 新增：壳内置 COS 给每个 App 的存储绑定（只存档案 id / 桶 / 地域）
            CREATE TABLE IF NOT EXISTS storage_bindings (
                app_id     TEXT PRIMARY KEY,
                profile_id TEXT NOT NULL,
                bucket     TEXT NOT NULL,
                region     TEXT NOT NULL,
                enabled    INTEGER NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL,
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );

            -- v8 新增：App → 壳 COS 连接的覆盖（只存 connection_id）。
            CREATE TABLE IF NOT EXISTS storage_overrides (
                app_id        TEXT PRIMARY KEY,
                connection_id TEXT NOT NULL,
                enabled       INTEGER NOT NULL DEFAULT 1,
                updated_at    INTEGER NOT NULL,
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );
            "#,
        )?;

        // v0 库：dir_grants 是旧形状，CREATE IF NOT EXISTS 不会补列，必须显式 ALTER。
        if from < 1 {
            for (col, ddl) in [
                (
                    "root_kind",
                    "ALTER TABLE dir_grants ADD COLUMN root_kind TEXT NOT NULL DEFAULT 'data_root'",
                ),
                (
                    "host_root",
                    "ALTER TABLE dir_grants ADD COLUMN host_root TEXT",
                ),
            ] {
                if !has_column(&self.conn, "dir_grants", col)? {
                    self.conn.execute_batch(ddl)?;
                }
            }
        }

        // v2：apps.declared_hosts（v0/v1 旧库都要补）。
        if from < 2 && !has_column(&self.conn, "apps", "declared_hosts")? {
            self.conn.execute_batch(
                "ALTER TABLE apps ADD COLUMN declared_hosts TEXT NOT NULL DEFAULT '[]'",
            )?;
        }

        // v3：downloads 的续传字段（v2 旧库补列；新库建表时已带）。
        if from < 3 {
            for (col, ddl) in [
                (
                    "resume_from",
                    "ALTER TABLE downloads ADD COLUMN resume_from INTEGER NOT NULL DEFAULT 0",
                ),
                (
                    "total_size",
                    "ALTER TABLE downloads ADD COLUMN total_size INTEGER",
                ),
                ("etag", "ALTER TABLE downloads ADD COLUMN etag TEXT"),
                (
                    "last_modified",
                    "ALTER TABLE downloads ADD COLUMN last_modified TEXT",
                ),
            ] {
                if !has_column(&self.conn, "downloads", col)? {
                    self.conn.execute_batch(ddl)?;
                }
            }
        }

        // v5：apps.short_name（manifest 的短名，面板磁贴用；旧库补列）。
        if from < 5 && !has_column(&self.conn, "apps", "short_name")? {
            self.conn
                .execute_batch("ALTER TABLE apps ADD COLUMN short_name TEXT")?;
        }
        // v5 回填：老应用没有这一列，短名从已存的 manifest 快照里取，
        // 这样升级后不用重装/等下一次更新，磁贴立刻就是短名。
        if from < 5 {
            backfill_short_names(&self.conn)?;
        }
        Ok(())
    }

    // ---------- 注册表 ----------

    pub fn insert_app(&self, a: &AppRecord) -> Result<()> {
        let declared = serde_json::to_string(&a.declared_perms)?;
        let hosts = serde_json::to_string(&a.declared_hosts)?;
        self.conn.execute(
            "INSERT INTO apps (app_id, origin, start_url, name, icon_path, manifest_snapshot, manifest_hash, declared_perms, declared_hosts, created_at, short_name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                a.app_id,
                a.origin,
                a.start_url,
                a.name,
                a.icon_path,
                a.manifest_snapshot,
                a.manifest_hash,
                declared,
                hosts,
                a.created_at,
                a.short_name,
            ],
        )?;
        Ok(())
    }

    pub fn delete_app(&self, app_id: &str) -> Result<()> {
        // 依赖 ON DELETE CASCADE 清理 perm_grants / dir_grants / media_handles /
        // overlay_prefs / hotkey_bindings；window_prefs 没有外键，单独删。
        self.conn
            .execute("DELETE FROM apps WHERE app_id = ?1", params![app_id])?;
        self.conn.execute(
            "DELETE FROM window_prefs WHERE app_id = ?1",
            params![app_id],
        )?;
        Ok(())
    }

    pub fn get_app(&self, app_id: &str) -> Result<Option<AppRecord>> {
        let row = self
            .conn
            .query_row(
                "SELECT app_id, origin, start_url, name, icon_path, manifest_snapshot, manifest_hash, declared_perms, declared_hosts, created_at, short_name
                 FROM apps WHERE app_id = ?1",
                params![app_id],
                row_to_app,
            )
            .optional()?;
        Ok(row)
    }

    /// 更新一条既有记录的 manifest 相关内容（§15-3 更新检测后回写）。
    pub fn update_app(&self, a: &AppRecord) -> Result<()> {
        let declared = serde_json::to_string(&a.declared_perms)?;
        let hosts = serde_json::to_string(&a.declared_hosts)?;
        self.conn.execute(
            "UPDATE apps SET origin = ?2, start_url = ?3, name = ?4, icon_path = ?5,
                    manifest_snapshot = ?6, manifest_hash = ?7, declared_perms = ?8,
                    declared_hosts = ?9, short_name = ?10
             WHERE app_id = ?1",
            params![
                a.app_id,
                a.origin,
                a.start_url,
                a.name,
                a.icon_path,
                a.manifest_snapshot,
                a.manifest_hash,
                declared,
                hosts,
                a.short_name,
            ],
        )?;
        Ok(())
    }

    pub fn list_apps(&self) -> Result<Vec<AppRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, origin, start_url, name, icon_path, manifest_snapshot, manifest_hash, declared_perms, declared_hosts, created_at, short_name
             FROM apps ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], row_to_app)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // ---------- 权限表（§6.4） ----------

    pub fn set_perm(&self, app_id: &str, perm: &str, granted: bool) -> Result<()> {
        if granted {
            self.conn.execute(
                "INSERT OR IGNORE INTO perm_grants (app_id, perm) VALUES (?1, ?2)",
                params![app_id, perm],
            )?;
        } else {
            self.conn.execute(
                "DELETE FROM perm_grants WHERE app_id = ?1 AND perm = ?2",
                params![app_id, perm],
            )?;
        }
        Ok(())
    }

    pub fn list_grants(&self, app_id: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT perm FROM perm_grants WHERE app_id = ?1")?;
        let rows = stmt.query_map(params![app_id], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn has_grant(&self, app_id: &str, perm: &str) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM perm_grants WHERE app_id = ?1 AND perm = ?2",
            params![app_id, perm],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    // ---------- 目录授权（§5.3） ----------

    pub fn add_dir_grant(&self, g: &DirGrant) -> Result<()> {
        self.conn.execute(
            "INSERT INTO dir_grants (grant_id, app_id, label, rel_path, mode, source, root_kind, host_root)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                g.grant_id,
                g.app_id,
                g.label,
                g.rel_path,
                g.mode,
                g.source,
                g.root_kind,
                g.host_root,
            ],
        )?;
        Ok(())
    }

    pub fn list_dir_grants(&self, app_id: &str) -> Result<Vec<DirGrant>> {
        // 旧库没有显式排序键，按 rowid（插入顺序，稳定且不需要迁移）。
        let mut stmt = self.conn.prepare(
            "SELECT grant_id, app_id, label, rel_path, mode, source, root_kind, host_root
             FROM dir_grants WHERE app_id = ?1 ORDER BY rowid",
        )?;
        let rows = stmt.query_map(params![app_id], row_to_grant)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_all_dir_grants(&self) -> Result<Vec<DirGrant>> {
        let mut stmt = self.conn.prepare(
            "SELECT grant_id, app_id, label, rel_path, mode, source, root_kind, host_root
             FROM dir_grants",
        )?;
        let rows = stmt.query_map([], row_to_grant)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_dir_grant(&self, grant_id: &str) -> Result<Option<DirGrant>> {
        let g = self
            .conn
            .query_row(
                "SELECT grant_id, app_id, label, rel_path, mode, source, root_kind, host_root
                 FROM dir_grants WHERE grant_id = ?1",
                params![grant_id],
                row_to_grant,
            )
            .optional()?;
        Ok(g)
    }

    pub fn find_dir_grant_by_label(&self, app_id: &str, label: &str) -> Result<Option<DirGrant>> {
        let g = self
            .conn
            .query_row(
                "SELECT grant_id, app_id, label, rel_path, mode, source, root_kind, host_root
                 FROM dir_grants WHERE app_id = ?1 AND label = ?2",
                params![app_id, label],
                row_to_grant,
            )
            .optional()?;
        Ok(g)
    }

    /// 同一 app 下是否已有指向该绝对路径的外部目录授权（R1 幂等）。
    pub fn find_external_grant(&self, app_id: &str, host_root: &str) -> Result<Option<DirGrant>> {
        let g = self
            .conn
            .query_row(
                "SELECT grant_id, app_id, label, rel_path, mode, source, root_kind, host_root
                 FROM dir_grants WHERE app_id = ?1 AND root_kind = 'external' AND host_root = ?2",
                params![app_id, host_root],
                row_to_grant,
            )
            .optional()?;
        Ok(g)
    }

    pub fn remove_dir_grant(&self, grant_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM dir_grants WHERE grant_id = ?1",
            params![grant_id],
        )?;
        Ok(())
    }

    // ---------- 窗口配置（§9.5） ----------

    pub fn get_pref(&self, app_id: &str) -> Result<Option<WindowPref>> {
        let p = self
            .conn
            .query_row(
                "SELECT app_id, width, height, x, y, topmost, frameless FROM window_prefs WHERE app_id = ?1",
                params![app_id],
                |r| {
                    Ok(WindowPref {
                        app_id: r.get(0)?,
                        width: r.get(1)?,
                        height: r.get(2)?,
                        x: r.get(3)?,
                        y: r.get(4)?,
                        topmost: r.get::<_, i64>(5)? != 0,
                        frameless: r.get::<_, i64>(6)? != 0,
                    })
                },
            )
            .optional()?;
        Ok(p)
    }

    pub fn save_pref(&self, p: &WindowPref) -> Result<()> {
        self.conn.execute(
            "INSERT INTO window_prefs (app_id, width, height, x, y, topmost, frameless)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(app_id) DO UPDATE SET
                width=excluded.width, height=excluded.height,
                x=excluded.x, y=excluded.y,
                topmost=excluded.topmost, frameless=excluded.frameless",
            params![
                p.app_id,
                p.width,
                p.height,
                p.x,
                p.y,
                p.topmost as i64,
                p.frameless as i64,
            ],
        )?;
        Ok(())
    }

    // ---------- 浮层偏好（R4） ----------

    pub fn get_overlay_pref(&self, app_id: &str, name: &str) -> Result<Option<OverlayPref>> {
        let p = self
            .conn
            .query_row(
                "SELECT app_id, name, x, y, width, height, topmost, click_through, visible
                 FROM overlay_prefs WHERE app_id = ?1 AND name = ?2",
                params![app_id, name],
                row_to_overlay,
            )
            .optional()?;
        Ok(p)
    }

    pub fn save_overlay_pref(&self, p: &OverlayPref) -> Result<()> {
        // `click_through` 列只为兼容老库保留：穿透是运行期危险态，**写入恒为 0**。
        // 落库 + 建窗时恢复的后果是「锁过一次的浮层以后每次都天生不可点击」，
        // 而穿透态下应用自己的关闭按钮点不到（见 `overlay::from_pref`）。
        self.conn.execute(
            "INSERT INTO overlay_prefs (app_id, name, x, y, width, height, topmost, click_through, visible)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(app_id, name) DO UPDATE SET
                x=excluded.x, y=excluded.y, width=excluded.width, height=excluded.height,
                topmost=excluded.topmost, click_through=excluded.click_through,
                visible=excluded.visible",
            params![
                p.app_id,
                p.name,
                p.x,
                p.y,
                p.width,
                p.height,
                p.topmost as i64,
                0_i64,
                p.visible as i64,
            ],
        )?;
        Ok(())
    }

    // ---------- 媒体句柄（R3） ----------

    pub fn insert_media(&self, h: &MediaHandle) -> Result<()> {
        self.conn.execute(
            "INSERT INTO media_handles (media_id, app_id, grant_id, rel_path, mime, size, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                h.media_id,
                h.app_id,
                h.grant_id,
                h.rel_path,
                h.mime,
                h.size,
                h.created_at,
                h.expires_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_media(&self, media_id: &str) -> Result<Option<MediaHandle>> {
        let h = self
            .conn
            .query_row(
                "SELECT media_id, app_id, grant_id, rel_path, mime, size, created_at, expires_at
                 FROM media_handles WHERE media_id = ?1",
                params![media_id],
                row_to_media,
            )
            .optional()?;
        Ok(h)
    }

    pub fn delete_media(&self, media_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM media_handles WHERE media_id = ?1",
            params![media_id],
        )?;
        Ok(())
    }

    pub fn delete_media_for_app(&self, app_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM media_handles WHERE app_id = ?1",
            params![app_id],
        )?;
        Ok(())
    }

    pub fn delete_media_for_grant(&self, grant_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM media_handles WHERE grant_id = ?1",
            params![grant_id],
        )?;
        Ok(())
    }

    pub fn count_media(&self, app_id: &str) -> Result<i64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM media_handles WHERE app_id = ?1",
            params![app_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// 最旧的句柄（超出配额时淘汰）。
    pub fn oldest_media(&self, app_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT media_id FROM media_handles WHERE app_id = ?1 ORDER BY created_at LIMIT 1",
                params![app_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
    }

    pub fn prune_expired_media(&self, now: i64) -> Result<usize> {
        let n = self.conn.execute(
            "DELETE FROM media_handles WHERE expires_at <= ?1",
            params![now],
        )?;
        Ok(n)
    }

    // ---------- v9：远程媒体句柄（凭据引用元数据） ----------

    pub fn insert_remote_media(&self, m: &RemoteMedia) -> Result<()> {
        self.conn.execute(
            "INSERT INTO remote_media
             (media_id, app_id, url, headers, replace, mime, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                m.media_id,
                m.app_id,
                m.url,
                m.headers,
                m.replace,
                m.mime,
                m.created_at,
                m.expires_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_remote_media(&self, media_id: &str) -> Result<Option<RemoteMedia>> {
        Ok(self
            .conn
            .query_row(
                "SELECT media_id, app_id, url, headers, replace, mime, created_at, expires_at
                 FROM remote_media WHERE media_id = ?1",
                params![media_id],
                row_to_remote_media,
            )
            .optional()?)
    }

    pub fn delete_remote_media(&self, media_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM remote_media WHERE media_id = ?1",
            params![media_id],
        )?;
        Ok(())
    }

    pub fn delete_remote_media_for_app(&self, app_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM remote_media WHERE app_id = ?1",
            params![app_id],
        )?;
        Ok(())
    }

    pub fn count_remote_media(&self, app_id: &str) -> Result<i64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM remote_media WHERE app_id = ?1",
            params![app_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    pub fn oldest_remote_media(&self, app_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT media_id FROM remote_media WHERE app_id = ?1 ORDER BY created_at LIMIT 1",
                params![app_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
    }

    pub fn prune_expired_remote_media(&self, now: i64) -> Result<usize> {
        let n = self.conn.execute(
            "DELETE FROM remote_media WHERE expires_at <= ?1",
            params![now],
        )?;
        Ok(n)
    }

    pub fn touch_remote_media(&self, media_id: &str, expires_at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE remote_media SET expires_at = ?2 WHERE media_id = ?1",
            params![media_id, expires_at],
        )?;
        Ok(())
    }

    // ---------- 全局快捷键（R10） ----------

    pub fn insert_hotkey(&self, b: &HotkeyBinding) -> Result<()> {
        self.conn.execute(
            "INSERT INTO hotkey_bindings (binding_id, app_id, accelerator, action, title, enabled)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                b.binding_id,
                b.app_id,
                b.accelerator,
                b.action,
                b.title,
                b.enabled as i64,
            ],
        )?;
        Ok(())
    }

    pub fn set_hotkey_enabled(&self, binding_id: &str, enabled: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE hotkey_bindings SET enabled = ?2 WHERE binding_id = ?1",
            params![binding_id, enabled as i64],
        )?;
        Ok(())
    }

    pub fn list_hotkeys(&self, app_id: &str) -> Result<Vec<HotkeyBinding>> {
        let mut stmt = self.conn.prepare(
            "SELECT binding_id, app_id, accelerator, action, title, enabled
             FROM hotkey_bindings WHERE app_id = ?1 ORDER BY rowid",
        )?;
        let rows = stmt.query_map(params![app_id], row_to_hotkey)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_all_hotkeys(&self) -> Result<Vec<HotkeyBinding>> {
        let mut stmt = self.conn.prepare(
            "SELECT binding_id, app_id, accelerator, action, title, enabled
             FROM hotkey_bindings ORDER BY rowid",
        )?;
        let rows = stmt.query_map([], row_to_hotkey)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_hotkey(&self, binding_id: &str) -> Result<Option<HotkeyBinding>> {
        Ok(self
            .conn
            .query_row(
                "SELECT binding_id, app_id, accelerator, action, title, enabled
                 FROM hotkey_bindings WHERE binding_id = ?1",
                params![binding_id],
                row_to_hotkey,
            )
            .optional()?)
    }

    pub fn delete_hotkey(&self, binding_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM hotkey_bindings WHERE binding_id = ?1",
            params![binding_id],
        )?;
        Ok(())
    }

    pub fn count_hotkeys(&self, app_id: &str) -> Result<i64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM hotkey_bindings WHERE app_id = ?1",
            params![app_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    // ---------- 运行时批准的网络主机（v0.3） ----------

    pub fn upsert_net_host(&self, h: &NetHost) -> Result<()> {
        self.conn.execute(
            "INSERT INTO net_hosts (app_id, host, port, scheme, approved_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(app_id, host, port, scheme) DO UPDATE SET approved_at = excluded.approved_at",
            params![h.app_id, h.host, h.port, h.scheme, h.approved_at],
        )?;
        Ok(())
    }

    pub fn list_net_hosts(&self, app_id: &str) -> Result<Vec<NetHost>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, host, port, scheme, approved_at
             FROM net_hosts WHERE app_id = ?1 ORDER BY approved_at",
        )?;
        let rows = stmt.query_map(params![app_id], row_to_net_host)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn remove_net_host(&self, app_id: &str, host: &str, port: u16, scheme: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM net_hosts WHERE app_id = ?1 AND host = ?2 AND port = ?3 AND scheme = ?4",
            params![app_id, host, port, scheme],
        )?;
        Ok(())
    }

    pub fn count_net_hosts(&self, app_id: &str) -> Result<i64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM net_hosts WHERE app_id = ?1",
            params![app_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    // ---------- 应用自带扩展的启动确认（v0.4） ----------

    pub fn get_svc_approval(&self, app_id: &str, service_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT spec_hash FROM svc_approvals WHERE app_id = ?1 AND service_id = ?2",
                params![app_id, service_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn upsert_svc_approval(
        &self,
        app_id: &str,
        service_id: &str,
        spec_hash: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO svc_approvals (app_id, service_id, spec_hash, approved_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(app_id, service_id) DO UPDATE SET spec_hash = excluded.spec_hash,
                 approved_at = excluded.approved_at",
            params![app_id, service_id, spec_hash, crate::util::now_ms()],
        )?;
        Ok(())
    }

    pub fn delete_svc_approval(&self, app_id: &str, service_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM svc_approvals WHERE app_id = ?1 AND service_id = ?2",
            params![app_id, service_id],
        )?;
        Ok(())
    }

    /// 面板「插件」用：列出该应用已确认过的插件（service_id, spec_hash, approved_at）。
    /// 面板只展示 id 与运行态，**不**展示 spec_hash（参数哈希，属调试信息）。
    pub fn list_svc_approvals(&self, app_id: &str) -> Result<Vec<(String, String, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT service_id, spec_hash, approved_at FROM svc_approvals
             WHERE app_id = ?1 ORDER BY service_id",
        )?;
        let rows = stmt.query_map(params![app_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // ---------- svc_secrets（v6）：应用 → 凭据档案的引用 ----------

    /// 记下「这个应用的某个用途用哪个凭据档案」。只存 id，值永远不落库。
    pub fn upsert_svc_secret(&self, app_id: &str, purpose: &str, profile_id: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO svc_secrets (app_id, purpose, profile_id, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(app_id, purpose) DO UPDATE SET profile_id = excluded.profile_id,
                 updated_at = excluded.updated_at",
            params![app_id, purpose, profile_id, crate::util::now_ms()],
        )?;
        Ok(())
    }

    pub fn svc_secret(&self, app_id: &str, purpose: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT profile_id FROM svc_secrets WHERE app_id = ?1 AND purpose = ?2",
                params![app_id, purpose],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn remove_svc_secret(&self, app_id: &str, purpose: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM svc_secrets WHERE app_id = ?1 AND purpose = ?2",
            params![app_id, purpose],
        )?;
        Ok(())
    }

    /// 面板用：谁在引用这个档案（app_id, purpose）。
    pub fn list_svc_secrets_for_profile(&self, profile_id: &str) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, purpose FROM svc_secrets WHERE profile_id = ?1
             ORDER BY app_id, purpose",
        )?;
        let rows = stmt.query_map(params![profile_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 面板用：这个应用引用了哪些档案（purpose, profile_id）。
    pub fn list_svc_secrets_of_app(&self, app_id: &str) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT purpose, profile_id FROM svc_secrets WHERE app_id = ?1 ORDER BY purpose",
        )?;
        let rows = stmt.query_map(params![app_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // ---------- storage_bindings（v7）：壳内置 COS 的 App 绑定 ----------

    pub fn upsert_storage_binding(&self, b: &StorageBinding) -> Result<()> {
        self.conn.execute(
            "INSERT INTO storage_bindings (app_id, profile_id, bucket, region, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(app_id) DO UPDATE SET profile_id = excluded.profile_id,
                 bucket = excluded.bucket, region = excluded.region,
                 enabled = excluded.enabled, updated_at = excluded.updated_at",
            params![
                b.app_id,
                b.profile_id,
                b.bucket,
                b.region,
                i64::from(b.enabled),
                b.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn get_storage_binding(&self, app_id: &str) -> Result<Option<StorageBinding>> {
        Ok(self
            .conn
            .query_row(
                "SELECT app_id, profile_id, bucket, region, enabled, updated_at
                 FROM storage_bindings WHERE app_id = ?1",
                params![app_id],
                |r| {
                    Ok(StorageBinding {
                        app_id: r.get(0)?,
                        profile_id: r.get(1)?,
                        bucket: r.get(2)?,
                        region: r.get(3)?,
                        enabled: r.get::<_, i64>(4)? != 0,
                        updated_at: r.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn list_storage_bindings(&self) -> Result<Vec<StorageBinding>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, profile_id, bucket, region, enabled, updated_at
             FROM storage_bindings ORDER BY app_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(StorageBinding {
                app_id: r.get(0)?,
                profile_id: r.get(1)?,
                bucket: r.get(2)?,
                region: r.get(3)?,
                enabled: r.get::<_, i64>(4)? != 0,
                updated_at: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_storage_binding(&self, app_id: &str) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM storage_bindings WHERE app_id = ?1",
            params![app_id],
        )?;
        Ok(n > 0)
    }

    // ---------- v8：App → 壳 COS 连接覆盖（只存连接 id） ----------

    pub fn upsert_storage_override(&self, o: &StorageOverride) -> Result<()> {
        self.conn.execute(
            "INSERT INTO storage_overrides (app_id, connection_id, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(app_id) DO UPDATE SET connection_id = excluded.connection_id,
                 enabled = excluded.enabled, updated_at = excluded.updated_at",
            params![
                o.app_id,
                o.connection_id,
                i64::from(o.enabled),
                o.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn get_storage_override(&self, app_id: &str) -> Result<Option<StorageOverride>> {
        Ok(self
            .conn
            .query_row(
                "SELECT app_id, connection_id, enabled, updated_at
                 FROM storage_overrides WHERE app_id = ?1",
                params![app_id],
                |r| {
                    Ok(StorageOverride {
                        app_id: r.get(0)?,
                        connection_id: r.get(1)?,
                        enabled: r.get::<_, i64>(2)? != 0,
                        updated_at: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn list_storage_overrides(&self) -> Result<Vec<StorageOverride>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, connection_id, enabled, updated_at
             FROM storage_overrides ORDER BY app_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(StorageOverride {
                app_id: r.get(0)?,
                connection_id: r.get(1)?,
                enabled: r.get::<_, i64>(2)? != 0,
                updated_at: r.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_storage_override(&self, app_id: &str) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM storage_overrides WHERE app_id = ?1",
            params![app_id],
        )?;
        Ok(n > 0)
    }

    // ---------- v0.9 备份导出：全表元数据（不含凭据值 / 目录授权 / 下载 / 审计） ----------

    pub fn list_all_grants(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT app_id, perm FROM perm_grants ORDER BY app_id, perm")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_all_window_prefs(&self) -> Result<Vec<WindowPref>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, width, height, x, y, topmost, frameless FROM window_prefs ORDER BY app_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(WindowPref {
                app_id: r.get(0)?,
                width: r.get(1)?,
                height: r.get(2)?,
                x: r.get(3)?,
                y: r.get(4)?,
                topmost: r.get::<_, i64>(5)? != 0,
                frameless: r.get::<_, i64>(6)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_all_overlay_prefs(&self) -> Result<Vec<OverlayPref>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, name, x, y, width, height, topmost, click_through, visible
             FROM overlay_prefs ORDER BY app_id, name",
        )?;
        let rows = stmt.query_map([], row_to_overlay)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_all_net_hosts(&self) -> Result<Vec<NetHost>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, host, port, scheme, approved_at FROM net_hosts
             ORDER BY app_id, host, port, scheme",
        )?;
        let rows = stmt.query_map([], row_to_net_host)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_all_net_types(&self) -> Result<Vec<NetType>> {
        let mut stmt = self
            .conn
            .prepare("SELECT app_id, kind, approved_at FROM net_types ORDER BY app_id, kind")?;
        let rows = stmt.query_map([], row_to_net_type)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_all_svc_secrets(&self) -> Result<Vec<(String, String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, purpose, profile_id FROM svc_secrets ORDER BY app_id, purpose",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_all_svc_approvals(&self) -> Result<Vec<(String, String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, service_id, spec_hash FROM svc_approvals ORDER BY app_id, service_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // ---------- 通用 KV（meta 表）：更新检查节流 / 待确认标记 ----------
    pub fn get_meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn delete_meta(&self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM meta WHERE key = ?1", params![key])?;
        Ok(())
    }

    // ---------- 运行时批准的下载类型（v0.3） ----------

    pub fn upsert_net_type(&self, app_id: &str, kind: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO net_types (app_id, kind, approved_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(app_id, kind) DO UPDATE SET approved_at = excluded.approved_at",
            params![app_id, kind, crate::util::now_ms()],
        )?;
        Ok(())
    }

    pub fn list_net_types(&self, app_id: &str) -> Result<Vec<NetType>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, kind, approved_at FROM net_types WHERE app_id = ?1 ORDER BY approved_at",
        )?;
        let rows = stmt.query_map(params![app_id], row_to_net_type)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn remove_net_type(&self, app_id: &str, kind: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM net_types WHERE app_id = ?1 AND kind = ?2",
            params![app_id, kind],
        )?;
        Ok(())
    }

    // ---------- 下载记录（v0.3） ----------

    pub fn insert_download(&self, d: &DownloadRecord) -> Result<()> {
        self.conn.execute(
            "INSERT INTO downloads (download_id, app_id, grant_id, rel_path, tmp_rel, url_host,
                    url_path, status, kind, mime, size, sha256, error, resume_from, total_size,
                    etag, last_modified, created_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params![
                d.download_id,
                d.app_id,
                d.grant_id,
                d.rel_path,
                d.tmp_rel,
                d.url_host,
                d.url_path,
                d.status,
                d.kind,
                d.mime,
                d.size,
                d.sha256,
                d.error,
                d.resume_from,
                d.total_size,
                d.etag,
                d.last_modified,
                d.created_at,
                d.finished_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_download(&self, d: &DownloadRecord) -> Result<()> {
        self.conn.execute(
            "UPDATE downloads SET rel_path = ?2, tmp_rel = ?3, status = ?4, kind = ?5,
                    mime = ?6, size = ?7, sha256 = ?8, error = ?9, resume_from = ?10,
                    total_size = ?11, etag = ?12, last_modified = ?13, finished_at = ?14
             WHERE download_id = ?1",
            params![
                d.download_id,
                d.rel_path,
                d.tmp_rel,
                d.status,
                d.kind,
                d.mime,
                d.size,
                d.sha256,
                d.error,
                d.resume_from,
                d.total_size,
                d.etag,
                d.last_modified,
                d.finished_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_download(&self, download_id: &str) -> Result<Option<DownloadRecord>> {
        Ok(self
            .conn
            .query_row(
                "SELECT download_id, app_id, grant_id, rel_path, tmp_rel, url_host, url_path,
                        status, kind, mime, size, sha256, error, resume_from, total_size, etag,
                        last_modified, created_at, finished_at
                 FROM downloads WHERE download_id = ?1",
                params![download_id],
                row_to_download,
            )
            .optional()?)
    }

    pub fn list_downloads(&self, app_id: &str, limit: i64) -> Result<Vec<DownloadRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT download_id, app_id, grant_id, rel_path, tmp_rel, url_host, url_path,
                    status, kind, mime, size, sha256, error, resume_from, total_size, etag,
                    last_modified, created_at, finished_at
             FROM downloads WHERE app_id = ?1 ORDER BY created_at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![app_id, limit], row_to_download)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 最近一条可续传的记录（paused / interrupted / failed）且 `.part` 仍在。
    pub fn find_resumable_download(
        &self,
        app_id: &str,
        grant_id: &str,
        rel_path: &str,
    ) -> Result<Option<DownloadRecord>> {
        Ok(self
            .conn
            .query_row(
                "SELECT download_id, app_id, grant_id, rel_path, tmp_rel, url_host, url_path,
                        status, kind, mime, size, sha256, error, resume_from, total_size, etag,
                        last_modified, created_at, finished_at
                 FROM downloads
                 WHERE app_id = ?1 AND grant_id = ?2 AND rel_path = ?3
                   AND status IN ('paused','interrupted','failed') AND tmp_rel IS NOT NULL
                 ORDER BY created_at DESC LIMIT 1",
                params![app_id, grant_id, rel_path],
                row_to_download,
            )
            .optional()?)
    }

    /// 上次壳异常退出时残留的 `running` 记录（启动清理用）。
    pub fn list_running_downloads(&self) -> Result<Vec<DownloadRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT download_id, app_id, grant_id, rel_path, tmp_rel, url_host, url_path,
                    status, kind, mime, size, sha256, error, resume_from, total_size, etag,
                    last_modified, created_at, finished_at
             FROM downloads WHERE status = 'running'",
        )?;
        let rows = stmt.query_map([], row_to_download)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_download(&self, download_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM downloads WHERE download_id = ?1",
            params![download_id],
        )?;
        Ok(())
    }

    /// 指定时间之前、且仍带 `.part` 的记录（启动清理过期临时文件用）。
    pub fn list_downloads_before(&self, before_ms: i64) -> Result<Vec<DownloadRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT download_id, app_id, grant_id, rel_path, tmp_rel, url_host, url_path,
                    status, kind, mime, size, sha256, error, resume_from, total_size, etag,
                    last_modified, created_at, finished_at
             FROM downloads WHERE created_at < ?1 AND tmp_rel IS NOT NULL",
        )?;
        let rows = stmt.query_map(params![before_ms], row_to_download)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 删除早于 `before_ms` 的已结束记录（保留 running）。
    pub fn prune_downloads(&self, before_ms: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM downloads WHERE status != 'running' AND created_at < ?1",
            params![before_ms],
        )?;
        Ok(())
    }

    /// 完成的下载记录只留 24 小时：文件已落在授权目录里，长期保留只会让面板变成日志。
    pub fn prune_done_downloads(&self, before_ms: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM downloads WHERE status = 'done' AND created_at < ?1",
            params![before_ms],
        )?;
        Ok(())
    }
}

// ---------- 行映射 ----------

fn row_to_app(r: &rusqlite::Row<'_>) -> rusqlite::Result<AppRecord> {
    Ok(AppRecord {
        app_id: r.get(0)?,
        origin: r.get(1)?,
        start_url: r.get(2)?,
        name: r.get(3)?,
        icon_path: r.get(4)?,
        manifest_snapshot: r.get(5)?,
        manifest_hash: r.get(6)?,
        declared_perms: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
        declared_hosts: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        created_at: r.get(9)?,
        short_name: r.get(10)?,
    })
}

fn row_to_net_host(r: &rusqlite::Row<'_>) -> rusqlite::Result<NetHost> {
    Ok(NetHost {
        app_id: r.get(0)?,
        host: r.get(1)?,
        port: r.get(2)?,
        scheme: r.get(3)?,
        approved_at: r.get(4)?,
    })
}

fn row_to_net_type(r: &rusqlite::Row<'_>) -> rusqlite::Result<NetType> {
    Ok(NetType {
        app_id: r.get(0)?,
        kind: r.get(1)?,
        approved_at: r.get(2)?,
    })
}

fn row_to_download(r: &rusqlite::Row<'_>) -> rusqlite::Result<DownloadRecord> {
    Ok(DownloadRecord {
        download_id: r.get(0)?,
        app_id: r.get(1)?,
        grant_id: r.get(2)?,
        rel_path: r.get(3)?,
        tmp_rel: r.get(4)?,
        url_host: r.get(5)?,
        url_path: r.get(6)?,
        status: r.get(7)?,
        kind: r.get(8)?,
        mime: r.get(9)?,
        size: r.get(10)?,
        sha256: r.get(11)?,
        error: r.get(12)?,
        resume_from: r.get(13)?,
        total_size: r.get(14)?,
        etag: r.get(15)?,
        last_modified: r.get(16)?,
        created_at: r.get(17)?,
        finished_at: r.get(18)?,
    })
}

fn row_to_grant(r: &rusqlite::Row<'_>) -> rusqlite::Result<DirGrant> {
    Ok(DirGrant {
        grant_id: r.get(0)?,
        app_id: r.get(1)?,
        label: r.get(2)?,
        rel_path: r.get(3)?,
        mode: r.get(4)?,
        source: r.get(5)?,
        root_kind: r.get(6)?,
        host_root: r.get(7)?,
    })
}

fn row_to_overlay(r: &rusqlite::Row<'_>) -> rusqlite::Result<OverlayPref> {
    Ok(OverlayPref {
        app_id: r.get(0)?,
        name: r.get(1)?,
        x: r.get(2)?,
        y: r.get(3)?,
        width: r.get(4)?,
        height: r.get(5)?,
        topmost: r.get::<_, i64>(6)? != 0,
        click_through: r.get::<_, i64>(7)? != 0,
        visible: r.get::<_, i64>(8)? != 0,
    })
}

fn row_to_media(r: &rusqlite::Row<'_>) -> rusqlite::Result<MediaHandle> {
    Ok(MediaHandle {
        media_id: r.get(0)?,
        app_id: r.get(1)?,
        grant_id: r.get(2)?,
        rel_path: r.get(3)?,
        mime: r.get(4)?,
        size: r.get(5)?,
        created_at: r.get(6)?,
        expires_at: r.get(7)?,
    })
}

fn row_to_remote_media(r: &rusqlite::Row<'_>) -> rusqlite::Result<RemoteMedia> {
    Ok(RemoteMedia {
        media_id: r.get(0)?,
        app_id: r.get(1)?,
        url: r.get(2)?,
        headers: r.get(3)?,
        replace: r.get(4)?,
        mime: r.get(5)?,
        created_at: r.get(6)?,
        expires_at: r.get(7)?,
    })
}

fn row_to_hotkey(r: &rusqlite::Row<'_>) -> rusqlite::Result<HotkeyBinding> {
    Ok(HotkeyBinding {
        binding_id: r.get(0)?,
        app_id: r.get(1)?,
        accelerator: r.get(2)?,
        action: r.get(3)?,
        title: r.get(4)?,
        enabled: r.get::<_, i64>(5)? != 0,
    })
}

// ---------- 迁移辅助 ----------

fn probe_version(path: &Path) -> i64 {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .ok()
        .and_then(|c| {
            c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .ok()
        })
        .unwrap_or(0)
}

/// 迁移前备份（best-effort：失败只警告，不阻断开库——迁移本身仍有事务保护）。
fn backup(path: &Path, version: i64) {
    let target = path.with_extension(format!("db.bak-v{version}"));
    match std::fs::copy(path, &target) {
        Ok(bytes) => eprintln!(
            "已备份 shell.db（v{version}，{bytes} 字节）→ {}",
            target.display()
        ),
        Err(e) => eprintln!("备份 shell.db 失败（继续迁移）：{e}"),
    }
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// v5 迁移：把已安装应用 manifest 快照里的 `short_name` 回填到新列。
///
/// 快照是安装时的原文；解析失败（历史脏数据）就跳过——磁贴退回全名，不影响使用。
fn backfill_short_names(conn: &Connection) -> Result<()> {
    let mut stmt =
        conn.prepare("SELECT app_id, manifest_snapshot FROM apps WHERE short_name IS NULL")?;
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    drop(stmt);
    for (app_id, snapshot) in rows {
        let short = serde_json::from_str::<serde_json::Value>(&snapshot)
            .ok()
            .and_then(|v| {
                v.get("short_name")
                    .and_then(|s| s.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            });
        let Some(short) = short else { continue };
        conn.execute(
            "UPDATE apps SET short_name = ?2 WHERE app_id = ?1",
            params![app_id, short],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AppRecord;
    use std::path::PathBuf;

    fn temp_db(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "xshell-db-{tag}-{}.sqlite",
            crate::util::new_token()
        ))
    }

    fn sample_app(app_id: &str) -> AppRecord {
        AppRecord {
            app_id: app_id.into(),
            origin: "https://example.com".into(),
            start_url: "https://example.com/".into(),
            name: "Example".into(),
            short_name: Some("eg".into()),
            icon_path: None,
            manifest_snapshot: "{}".into(),
            manifest_hash: "h".into(),
            declared_perms: vec!["fs.dir.external".into()],
            declared_hosts: vec![],
            created_at: 1,
        }
    }

    /// 造一个 v0 形状的旧库（无 root_kind/host_root、user_version=0），验证迁移。
    fn make_v0_db(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE apps (
                app_id TEXT PRIMARY KEY, origin TEXT NOT NULL, start_url TEXT NOT NULL,
                name TEXT NOT NULL, icon_path TEXT, manifest_snapshot TEXT NOT NULL,
                manifest_hash TEXT NOT NULL, declared_perms TEXT NOT NULL, created_at INTEGER NOT NULL
            );
            CREATE TABLE perm_grants (
                app_id TEXT NOT NULL, perm TEXT NOT NULL, PRIMARY KEY (app_id, perm),
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );
            CREATE TABLE dir_grants (
                grant_id TEXT PRIMARY KEY, app_id TEXT NOT NULL, label TEXT NOT NULL,
                rel_path TEXT NOT NULL, mode TEXT NOT NULL, source TEXT NOT NULL,
                FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
            );
            CREATE TABLE window_prefs (
                app_id TEXT PRIMARY KEY, width INTEGER NOT NULL, height INTEGER NOT NULL,
                x INTEGER, y INTEGER, topmost INTEGER NOT NULL DEFAULT 0,
                frameless INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            INSERT INTO apps VALUES ('a1','https://example.com','https://example.com/','Old',NULL,'{}','h','[]',7);
            INSERT INTO dir_grants VALUES ('g1','a1','old','apps/a1/data','rw','own');
            PRAGMA user_version = 0;
            "#,
        )
        .unwrap();
    }

    /// 真实 v0 库的迁移演练：设置 `XSHELL_LEGACY_DB=<真实 shell.db 的副本>` 时才跑
    /// （CI 没有这个文件，正常测试跳过）。用来验证「不是只有手写的合成 v0 库能迁」。
    #[test]
    fn migrates_real_legacy_db_snapshot() {
        let Ok(src) = std::env::var("XSHELL_LEGACY_DB") else {
            return;
        };
        let path = temp_db("real");
        std::fs::copy(&src, &path).unwrap();
        let before_apps: i64 = {
            let c = Connection::open(&path).unwrap();
            c.query_row("SELECT COUNT(*) FROM apps", [], |r| r.get(0))
                .unwrap()
        };

        let db = Db::open(&path).unwrap();
        assert_eq!(db.version(), SCHEMA_VERSION);
        assert_eq!(db.list_apps().unwrap().len() as i64, before_apps);
        // 旧 grant 全部补默认值，行为不变。
        for g in db.list_all_dir_grants().unwrap() {
            assert_eq!(g.root_kind, "data_root");
            assert!(g.host_root.is_none());
        }
        // 迁移前备份存在。
        assert!(path.with_extension("db.bak-v0").exists());

        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db.bak-v0"));
    }

    #[test]
    fn fresh_db_has_current_version_and_new_tables() {
        let path = temp_db("fresh");
        let db = Db::open(&path).unwrap();
        assert_eq!(db.version(), SCHEMA_VERSION);
        assert!(has_column(&db.conn, "dir_grants", "root_kind").unwrap());
        assert!(has_column(&db.conn, "dir_grants", "host_root").unwrap());
        assert!(has_column(&db.conn, "apps", "declared_hosts").unwrap());
        let n: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('net_hosts','downloads','net_types','svc_approvals')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 4);
        assert!(has_column(&db.conn, "downloads", "resume_from").unwrap());
        drop(db);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn migrates_v0_db_and_preserves_rows() {
        let path = temp_db("v0");
        make_v0_db(&path);

        let db = Db::open(&path).unwrap();
        assert_eq!(db.version(), SCHEMA_VERSION);

        let app = db.get_app("a1").unwrap().expect("app 应保留");
        assert_eq!(app.name, "Old");
        assert!(app.declared_hosts.is_empty());

        let grants = db.list_dir_grants("a1").unwrap();
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].rel_path, "apps/a1/data");
        // 旧行补默认值，行为不变。
        assert_eq!(grants[0].root_kind, "data_root");
        assert!(grants[0].host_root.is_none());

        // 旧库升级后，新表可写。
        db.insert_media(&MediaHandle {
            media_id: "m1".into(),
            app_id: "a1".into(),
            grant_id: "g1".into(),
            rel_path: "a.flac".into(),
            mime: "audio/flac".into(),
            size: 10,
            created_at: 1,
            expires_at: 2,
        })
        .unwrap();
        assert_eq!(db.count_media("a1").unwrap(), 1);

        drop(db);
        // 备份存在（迁移前写入）。
        assert!(path.with_extension("db.bak-v0").exists());
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db.bak-v0"));
    }

    #[test]
    fn reopen_is_idempotent() {
        let path = temp_db("reopen");
        {
            let db = Db::open(&path).unwrap();
            db.insert_app(&sample_app("a2")).unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.version(), SCHEMA_VERSION);
        assert!(db.get_app("a2").unwrap().is_some());
        drop(db);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn external_grant_roundtrip_and_idempotent_lookup() {
        let path = temp_db("external");
        let db = Db::open(&path).unwrap();
        db.insert_app(&sample_app("a3")).unwrap();
        let g = DirGrant::external("a3", "Music", r"D:\Music", "ro");
        db.add_dir_grant(&g).unwrap();

        let found = db
            .find_external_grant("a3", r"D:\Music")
            .unwrap()
            .expect("应能按绝对路径查到");
        assert_eq!(found.grant_id, g.grant_id);
        assert!(found.is_external());
        assert_eq!(found.rel_path, "");

        drop(db);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn deleting_app_cascades_media_overlay_hotkey() {
        let path = temp_db("cascade");
        let db = Db::open(&path).unwrap();
        db.insert_app(&sample_app("a4")).unwrap();
        db.insert_media(&MediaHandle {
            media_id: "m".into(),
            app_id: "a4".into(),
            grant_id: "g".into(),
            rel_path: "x".into(),
            mime: "audio/mpeg".into(),
            size: 1,
            created_at: 1,
            expires_at: 2,
        })
        .unwrap();
        db.save_overlay_pref(&OverlayPref::new("a4", "lyric"))
            .unwrap();
        db.insert_hotkey(&HotkeyBinding::new(
            "a4",
            "Ctrl+Alt+Space",
            "play_pause",
            None,
        ))
        .unwrap();

        db.delete_app("a4").unwrap();
        assert_eq!(db.count_media("a4").unwrap(), 0);
        assert!(db.get_overlay_pref("a4", "lyric").unwrap().is_none());
        assert!(db.list_hotkeys("a4").unwrap().is_empty());
        drop(db);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn migrates_v2_download_columns() {
        let path = temp_db("v2");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE apps (
                app_id TEXT PRIMARY KEY, origin TEXT NOT NULL, start_url TEXT NOT NULL,
                name TEXT NOT NULL, icon_path TEXT, manifest_snapshot TEXT NOT NULL,
                manifest_hash TEXT NOT NULL, declared_perms TEXT NOT NULL,
                declared_hosts TEXT NOT NULL DEFAULT '[]', created_at INTEGER NOT NULL
            );
            CREATE TABLE downloads (
                download_id TEXT PRIMARY KEY, app_id TEXT NOT NULL, grant_id TEXT NOT NULL,
                rel_path TEXT NOT NULL, tmp_rel TEXT, url_host TEXT NOT NULL,
                url_path TEXT NOT NULL, status TEXT NOT NULL, kind TEXT, mime TEXT,
                size INTEGER, sha256 TEXT, error TEXT, created_at INTEGER NOT NULL,
                finished_at INTEGER
            );
            INSERT INTO apps VALUES ('a1','https://example.com','https://example.com/','Old',
                NULL,'{}','h','[]','[]',1);
            INSERT INTO downloads VALUES ('d1','a1','g','a.mp3',NULL,'h','/a','done',NULL,NULL,
                1,NULL,NULL,1,2);
            PRAGMA user_version = 2;
            "#,
        )
        .unwrap();
        drop(conn);

        let db = Db::open(&path).unwrap();
        assert_eq!(db.version(), SCHEMA_VERSION);
        assert!(has_column(&db.conn, "downloads", "resume_from").unwrap());
        assert!(has_column(&db.conn, "downloads", "total_size").unwrap());
        let d = db.get_download("d1").unwrap().expect("旧下载记录应保留");
        assert_eq!(d.status, "done");
        assert_eq!(d.resume_from, 0);
        assert!(db.list_net_types("a1").unwrap().is_empty());
        drop(db);
        assert!(path.with_extension("db.bak-v2").exists());
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db.bak-v2"));
    }

    #[test]
    fn media_eviction_picks_oldest() {
        let path = temp_db("evict");
        let db = Db::open(&path).unwrap();
        db.insert_app(&sample_app("a5")).unwrap();
        for (i, id) in ["m1", "m2", "m3"].iter().enumerate() {
            db.insert_media(&MediaHandle {
                media_id: (*id).into(),
                app_id: "a5".into(),
                grant_id: "g".into(),
                rel_path: "x".into(),
                mime: "audio/mpeg".into(),
                size: 1,
                created_at: i as i64,
                expires_at: 100,
            })
            .unwrap();
        }
        assert_eq!(db.oldest_media("a5").unwrap().as_deref(), Some("m1"));
        db.prune_expired_media(100).unwrap();
        assert_eq!(db.count_media("a5").unwrap(), 0);
        drop(db);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn svc_secrets_roundtrip_and_refs() {
        let dir = std::env::temp_dir().join(format!("xshell-db-secrets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("shell.db")).unwrap();
        let app = sample_app("app1");
        db.insert_app(&app).unwrap();
        assert_eq!(db.svc_secret("app1", "storage").unwrap(), None);

        db.upsert_svc_secret("app1", "storage", "cos-main").unwrap();
        assert_eq!(
            db.svc_secret("app1", "storage").unwrap().as_deref(),
            Some("cos-main")
        );
        // 换档案
        db.upsert_svc_secret("app1", "storage", "cos-test").unwrap();
        assert_eq!(
            db.svc_secret("app1", "storage").unwrap().as_deref(),
            Some("cos-test")
        );
        // 引用查询
        let refs = db.list_svc_secrets_for_profile("cos-test").unwrap();
        assert_eq!(refs, vec![("app1".to_string(), "storage".to_string())]);
        let mine = db.list_svc_secrets_of_app("app1").unwrap();
        assert_eq!(mine, vec![("storage".to_string(), "cos-test".to_string())]);
        // 解绑
        db.remove_svc_secret("app1", "storage").unwrap();
        assert!(db.svc_secret("app1", "storage").unwrap().is_none());
    }

    #[test]
    fn svc_approvals_roundtrip_and_update() {
        let path = temp_db("svc");
        let db = Db::open(&path).unwrap();
        db.insert_app(&sample_app("a9")).unwrap();
        assert_eq!(db.get_svc_approval("a9", "engine").unwrap(), None);
        db.upsert_svc_approval("a9", "engine", "h1").unwrap();
        assert_eq!(
            db.get_svc_approval("a9", "engine").unwrap().as_deref(),
            Some("h1")
        );
        // 更新 exe/参数 = 覆盖 hash（用户重新确认后）
        db.upsert_svc_approval("a9", "engine", "h2").unwrap();
        assert_eq!(
            db.get_svc_approval("a9", "engine").unwrap().as_deref(),
            Some("h2")
        );
        db.delete_svc_approval("a9", "engine").unwrap();
        assert_eq!(db.get_svc_approval("a9", "engine").unwrap(), None);
    }

    #[test]
    fn svc_approvals_list_for_panel() {
        let path = temp_db("svc-list");
        let db = Db::open(&path).unwrap();
        db.insert_app(&sample_app("a10")).unwrap();
        db.insert_app(&sample_app("a11")).unwrap();
        db.upsert_svc_approval("a10", "localcache", "h1").unwrap();
        db.upsert_svc_approval("a10", "engine", "h2").unwrap();
        db.upsert_svc_approval("a11", "other", "h3").unwrap();
        let list = db.list_svc_approvals("a10").unwrap();
        assert_eq!(list.len(), 2);
        // 按 service_id 排序，且只返回本应用的
        assert_eq!(list[0].0, "engine");
        assert_eq!(list[1].0, "localcache");
        assert_eq!(list[1].1, "h1");
        assert!(list.iter().all(|(id, _, _)| id != "other"));
        assert!(db.list_svc_approvals("a12").unwrap().is_empty());
    }

    #[test]
    fn meta_roundtrip_used_by_update_state() {
        let path = temp_db("meta");
        let db = Db::open(&path).unwrap();
        assert_eq!(db.get_meta("update.checked.a1").unwrap(), None);
        db.set_meta("update.checked.a1", "1700000000000").unwrap();
        assert_eq!(
            db.get_meta("update.checked.a1").unwrap().as_deref(),
            Some("1700000000000")
        );
        // upsert
        db.set_meta("update.checked.a1", "1700000000001").unwrap();
        assert_eq!(
            db.get_meta("update.checked.a1").unwrap().as_deref(),
            Some("1700000000001")
        );
        db.delete_meta("update.checked.a1").unwrap();
        assert_eq!(db.get_meta("update.checked.a1").unwrap(), None);
        // 删除不存在的 key 是幂等的
        db.delete_meta("update.checked.a1").unwrap();
    }

    #[test]
    fn net_hosts_roundtrip_and_download_lifecycle() {
        let path = temp_db("net");
        let db = Db::open(&path).unwrap();
        db.insert_app(&sample_app("a6")).unwrap();

        let h = NetHost {
            app_id: "a6".into(),
            host: "192.168.1.9".into(),
            port: 8080,
            scheme: "http".into(),
            approved_at: 1,
        };
        db.upsert_net_host(&h).unwrap();
        db.upsert_net_host(&h).unwrap(); // 幂等
        assert_eq!(db.count_net_hosts("a6").unwrap(), 1);
        assert_eq!(db.list_net_hosts("a6").unwrap()[0].host, "192.168.1.9");
        db.remove_net_host("a6", "192.168.1.9", 8080, "http")
            .unwrap();
        assert_eq!(db.count_net_hosts("a6").unwrap(), 0);

        db.upsert_net_type("a6", "archive").unwrap();
        db.upsert_net_type("a6", "archive").unwrap();
        assert_eq!(db.list_net_types("a6").unwrap().len(), 1);
        assert_eq!(db.list_net_types("a6").unwrap()[0].kind, "archive");
        db.remove_net_type("a6", "archive").unwrap();
        assert!(db.list_net_types("a6").unwrap().is_empty());

        let d = DownloadRecord {
            download_id: "dl1".into(),
            app_id: "a6".into(),
            grant_id: "g".into(),
            rel_path: "cache/a.mp3".into(),
            tmp_rel: Some("cache/a.mp3.part-dl1".into()),
            url_host: "cdn.example".into(),
            url_path: "/a".into(),
            status: "running".into(),
            kind: None,
            mime: None,
            size: None,
            sha256: None,
            error: None,
            resume_from: 0,
            total_size: None,
            etag: None,
            last_modified: None,
            created_at: 1,
            finished_at: None,
        };
        db.insert_download(&d).unwrap();
        assert_eq!(db.get_download("dl1").unwrap().unwrap().status, "running");
        assert_eq!(db.list_running_downloads().unwrap().len(), 1);

        let mut done = d.clone();
        done.status = "done".into();
        done.tmp_rel = None;
        done.size = Some(123);
        done.sha256 = Some("ab".into());
        done.finished_at = Some(2);
        db.update_download(&done).unwrap();
        assert_eq!(db.get_download("dl1").unwrap().unwrap().status, "done");
        assert!(db.list_running_downloads().unwrap().is_empty());
        assert_eq!(db.list_downloads("a6", 10).unwrap().len(), 1);

        db.prune_downloads(10).unwrap();
        assert_eq!(db.list_downloads("a6", 10).unwrap().len(), 0);

        db.delete_app("a6").unwrap();
        db.insert_app(&sample_app("a7")).unwrap();
        db.upsert_net_host(&NetHost {
            app_id: "a7".into(),
            ..h.clone()
        })
        .unwrap();
        db.insert_download(&DownloadRecord {
            app_id: "a7".into(),
            ..d.clone()
        })
        .unwrap();
        db.delete_app("a7").unwrap();
        assert_eq!(db.count_net_hosts("a7").unwrap(), 0);
        assert!(db.get_download("dl1").unwrap().is_none());

        drop(db);
        let _ = std::fs::remove_file(&path);
    }

    /// v4（0.5.x 发布版）→ v5：补 `apps.short_name`，旧行照常可读。
    #[test]
    fn migrates_v4_db_and_adds_short_name() {
        let path = temp_db("v4");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE apps (
                app_id TEXT PRIMARY KEY, origin TEXT NOT NULL, start_url TEXT NOT NULL,
                name TEXT NOT NULL, icon_path TEXT, manifest_snapshot TEXT NOT NULL,
                manifest_hash TEXT NOT NULL, declared_perms TEXT NOT NULL,
                declared_hosts TEXT NOT NULL DEFAULT '[]', created_at INTEGER NOT NULL
            );
            INSERT INTO apps VALUES ('a1','https://example.com','https://example.com/','Old',
                NULL,'{}','h','[]','[]',1);
            INSERT INTO apps VALUES ('a2','https://x.example','https://x.example/','Long Name',
                NULL,'{"name":"Long Name","short_name":" XUI "}','h','[]','[]',2);
            PRAGMA user_version = 4;
            "#,
        )
        .unwrap();
        drop(conn);

        let db = Db::open(&path).unwrap();
        assert_eq!(db.version(), SCHEMA_VERSION);
        assert!(has_column(&db.conn, "apps", "short_name").unwrap());
        let rec = db.get_app("a1").unwrap().unwrap();
        assert_eq!(rec.name, "Old");
        assert_eq!(rec.short_name, None, "快照里没有 short_name 就不回填");

        // 老应用从已存的 manifest 快照回填短名（升级后不用重装）。
        let backfilled = db.get_app("a2").unwrap().unwrap();
        assert_eq!(backfilled.name, "Long Name");
        assert_eq!(backfilled.short_name.as_deref(), Some("XUI"));

        // 写回短名后能读出来（面板磁贴走的就是这条路径）。
        let mut rec = rec;
        rec.short_name = Some("短名".into());
        db.update_app(&rec).unwrap();
        assert_eq!(
            db.get_app("a1").unwrap().unwrap().short_name.as_deref(),
            Some("短名")
        );

        drop(db);
        let _ = std::fs::remove_file(&path);
    }

    /// 穿透不落库：`click_through=true` 写进去读出来必须是 `false`。
    ///
    /// 这是 2026-12-04「测试台浮层锁死后关不掉」的回归位：一旦按偏好恢复穿透，
    /// `win.create` 会直接建出一个点不动的窗口，应用自己的「关闭」也点不到。
    #[test]
    fn overlay_click_through_is_never_persisted() {
        let path = temp_db("overlay-pref");
        let db = Db::open(&path).unwrap();
        db.insert_app(&sample_app("a1")).unwrap();
        let mut p = OverlayPref::new("a1", "lyric");
        p.x = Some(10);
        p.y = Some(20);
        p.width = 560;
        p.height = 150;
        p.topmost = true;
        p.click_through = true;
        db.save_overlay_pref(&p).unwrap();

        let back = db.get_overlay_pref("a1", "lyric").unwrap().unwrap();
        assert!(!back.click_through, "click_through 不该被写进库里");
        // 位置 / 尺寸 / 置顶照常恢复（契约 §6.4 只承诺这些）。
        assert_eq!((back.width, back.height), (560, 150));
        assert_eq!((back.x, back.y), (Some(10), Some(20)));
        assert!(back.topmost);

        drop(db);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn storage_bindings_roundtrip_and_cascade() {
        let path = temp_db("storage-binding");
        let db = Db::open(&path).unwrap();
        db.insert_app(&sample_app("a1")).unwrap();
        let binding = StorageBinding {
            app_id: "a1".into(),
            profile_id: "cos-main".into(),
            bucket: "bucket-1".into(),
            region: "ap-guangzhou".into(),
            enabled: true,
            updated_at: 1,
        };
        db.upsert_storage_binding(&binding).unwrap();
        assert_eq!(db.get_storage_binding("a1").unwrap(), Some(binding.clone()));
        assert_eq!(db.list_storage_bindings().unwrap(), vec![binding]);

        db.delete_app("a1").unwrap();
        assert!(db.get_storage_binding("a1").unwrap().is_none());
        assert!(db.list_storage_bindings().unwrap().is_empty());
        drop(db);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn storage_overrides_roundtrip_and_cascade() {
        let path = temp_db("storage-override");
        let db = Db::open(&path).unwrap();
        db.insert_app(&sample_app("a1")).unwrap();
        let o = StorageOverride {
            app_id: "a1".into(),
            connection_id: "cos-other".into(),
            enabled: true,
            updated_at: 1,
        };
        db.upsert_storage_override(&o).unwrap();
        assert_eq!(db.get_storage_override("a1").unwrap(), Some(o.clone()));
        assert_eq!(db.list_storage_overrides().unwrap(), vec![o]);

        db.delete_app("a1").unwrap();
        assert!(db.get_storage_override("a1").unwrap().is_none());
        assert!(db.list_storage_overrides().unwrap().is_empty());
        drop(db);
        let _ = std::fs::remove_file(&path);
    }
}
