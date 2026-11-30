//! 持久层：`shell.db`（SQLite）。承载注册表 / 权限表 / 目录授权 / 窗口配置（§10.1）。

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{AppRecord, DirGrant, WindowPref};

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)
            .with_context(|| format!("打开数据库失败: {}", path.display()))?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS apps (
                app_id            TEXT PRIMARY KEY,
                origin            TEXT NOT NULL,
                start_url         TEXT NOT NULL,
                name              TEXT NOT NULL,
                icon_path         TEXT,
                manifest_snapshot TEXT NOT NULL,
                manifest_hash     TEXT NOT NULL,
                declared_perms    TEXT NOT NULL,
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
            "#,
        )?;
        Ok(())
    }

    // ---------- 注册表 ----------

    pub fn insert_app(&self, a: &AppRecord) -> Result<()> {
        let declared = serde_json::to_string(&a.declared_perms)?;
        self.conn.execute(
            "INSERT INTO apps (app_id, origin, start_url, name, icon_path, manifest_snapshot, manifest_hash, declared_perms, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                a.app_id,
                a.origin,
                a.start_url,
                a.name,
                a.icon_path,
                a.manifest_snapshot,
                a.manifest_hash,
                declared,
                a.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn delete_app(&self, app_id: &str) -> Result<()> {
        // 依赖 ON DELETE CASCADE 清理 perm_grants / dir_grants。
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
                "SELECT app_id, origin, start_url, name, icon_path, manifest_snapshot, manifest_hash, declared_perms, created_at
                 FROM apps WHERE app_id = ?1",
                params![app_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, i64>(8)?,
                    ))
                },
            )
            .optional()?;
        Ok(row.map(|t| AppRecord {
            app_id: t.0,
            origin: t.1,
            start_url: t.2,
            name: t.3,
            icon_path: t.4,
            manifest_snapshot: t.5,
            manifest_hash: t.6,
            declared_perms: serde_json::from_str(&t.7).unwrap_or_default(),
            created_at: t.8,
        }))
    }

    /// 更新一条既有记录的 manifest 相关内容（§15-3 更新检测后回写）。
    pub fn update_app(&self, a: &AppRecord) -> Result<()> {
        let declared = serde_json::to_string(&a.declared_perms)?;
        self.conn.execute(
            "UPDATE apps SET origin = ?2, start_url = ?3, name = ?4, icon_path = ?5,
                    manifest_snapshot = ?6, manifest_hash = ?7, declared_perms = ?8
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
            ],
        )?;
        Ok(())
    }

    pub fn list_apps(&self) -> Result<Vec<AppRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, origin, start_url, name, icon_path, manifest_snapshot, manifest_hash, declared_perms, created_at
             FROM apps ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, i64>(8)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let t = row?;
            out.push(AppRecord {
                app_id: t.0,
                origin: t.1,
                start_url: t.2,
                name: t.3,
                icon_path: t.4,
                manifest_snapshot: t.5,
                manifest_hash: t.6,
                declared_perms: serde_json::from_str(&t.7).unwrap_or_default(),
                created_at: t.8,
            });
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
            "INSERT INTO dir_grants (grant_id, app_id, label, rel_path, mode, source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![g.grant_id, g.app_id, g.label, g.rel_path, g.mode, g.source],
        )?;
        Ok(())
    }

    pub fn list_dir_grants(&self, app_id: &str) -> Result<Vec<DirGrant>> {
        let mut stmt = self.conn.prepare(
            "SELECT grant_id, app_id, label, rel_path, mode, source FROM dir_grants WHERE app_id = ?1",
        )?;
        let rows = stmt.query_map(params![app_id], |r| {
            Ok(DirGrant {
                grant_id: r.get(0)?,
                app_id: r.get(1)?,
                label: r.get(2)?,
                rel_path: r.get(3)?,
                mode: r.get(4)?,
                source: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_all_dir_grants(&self) -> Result<Vec<DirGrant>> {
        let mut stmt = self
            .conn
            .prepare("SELECT grant_id, app_id, label, rel_path, mode, source FROM dir_grants")?;
        let rows = stmt.query_map([], |r| {
            Ok(DirGrant {
                grant_id: r.get(0)?,
                app_id: r.get(1)?,
                label: r.get(2)?,
                rel_path: r.get(3)?,
                mode: r.get(4)?,
                source: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn find_dir_grant_by_label(&self, app_id: &str, label: &str) -> Result<Option<DirGrant>> {
        let g = self
            .conn
            .query_row(
                "SELECT grant_id, app_id, label, rel_path, mode, source FROM dir_grants WHERE app_id = ?1 AND label = ?2",
                params![app_id, label],
                |r| {
                    Ok(DirGrant {
                        grant_id: r.get(0)?,
                        app_id: r.get(1)?,
                        label: r.get(2)?,
                        rel_path: r.get(3)?,
                        mode: r.get(4)?,
                        source: r.get(5)?,
                    })
                },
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
}
