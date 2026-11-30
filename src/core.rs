//! 壳内核：注册表 / 权限 / 目录授权的业务逻辑，以及 §7.3 能力校验链的落地。
//!
//! 校验链中「token 合法 / origin 匹配 / 窗口实例匹配」三项依赖运行态（会话表、窗口表），
//! 由 `main` 中的窗口管理器完成；本模块负责「能力 ∈ granted_perms」与「参数落在目录授权
//! 作用域内」，并保证**每次调用现查授权表**（§6.4 撤销实时生效）。

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::capability::{self, CapError};
use crate::db::Db;
use crate::manifest::FetchedManifest;
use crate::model::{
    AppRecord, AppView, BASELINE_PERMS, DirGrant, PermView, REQUESTABLE_PERMS, WindowPref,
};
use crate::paths::DataRoot;
use crate::util::{b64, new_token, now_ms, sha256_hex, validate_slug};

/// 壳内核：持有 Data Root 与数据库句柄。
pub struct Core {
    pub data_root: DataRoot,
    pub db: Db,
}

impl Core {
    pub fn new(data_root: DataRoot) -> Result<Self> {
        data_root
            .init_layout()
            .context("初始化 Data Root 布局失败")?;
        let db = Db::open(&data_root.db_path())?;
        Ok(Self { data_root, db })
    }

    // ---------------- 视图模型 ----------------

    /// 面板用的 App 列表（含运行态与权限计数）。
    pub fn list_views(&self, running: &HashSet<String>) -> Result<Vec<AppView>> {
        let apps = self.db.list_apps()?;
        let mut out = Vec::with_capacity(apps.len());
        for a in apps {
            let granted_count = self.db.list_grants(&a.app_id)?.len();
            out.push(AppView {
                app_id: a.app_id.clone(),
                name: a.name.clone(),
                origin: a.origin.clone(),
                icon: a.icon_path.as_deref().and_then(icon_data_url),
                running: running.contains(&a.app_id),
                granted_count,
                declared_count: a.declared_perms.len(),
            });
        }
        Ok(out)
    }

    /// 权限详情：权限清单 + 目录授权列表。
    pub fn perm_views(&self, app_id: &str) -> Result<(Vec<PermView>, Vec<DirGrant>)> {
        let app = self
            .db
            .get_app(app_id)?
            .ok_or_else(|| anyhow::anyhow!("应用不存在"))?;
        let granted = self.db.list_grants(app_id)?;

        let mut perms = Vec::new();
        for (p, desc) in BASELINE_VIEW {
            perms.push(PermView {
                perm: (*p).to_string(),
                desc: (*desc).to_string(),
                baseline: true,
                declared: true,
                granted: granted.iter().any(|g| g == p),
            });
        }
        for (p, desc) in REQUESTABLE_PERMS {
            perms.push(PermView {
                perm: (*p).to_string(),
                desc: (*desc).to_string(),
                baseline: false,
                declared: app.declared_perms.iter().any(|d| d == p),
                granted: granted.iter().any(|g| g == p),
            });
        }
        let dirs = self.db.list_dir_grants(app_id)?;
        Ok((perms, dirs))
    }

    // ---------------- 安装 / 卸载 ----------------

    /// 安装：注册一条记录 + 建目录 + 写权限表 + 授予自有目录。
    ///
    /// 原子性（§4.3）：任一步失败即回滚已建的目录与数据库行，避免半装中间态。
    pub fn install(
        &self,
        m: &FetchedManifest,
        app_id: &str,
        approved: &[String],
        icon: Option<(Vec<u8>, String)>,
    ) -> Result<()> {
        if self.db.get_app(app_id)?.is_some() {
            anyhow::bail!("该应用已安装");
        }

        let result = self.install_inner(m, app_id, approved, icon);
        if result.is_err() {
            // 回滚（先删库再删目录；库删失败也不阻断目录清理）
            let _ = self.db.delete_app(app_id);
            let _ = std::fs::remove_dir_all(self.data_root.app_dir(app_id));
        }
        result
    }

    fn install_inner(
        &self,
        m: &FetchedManifest,
        app_id: &str,
        approved: &[String],
        icon: Option<(Vec<u8>, String)>,
    ) -> Result<()> {
        // 1. 目录：App 私有目录由壳在 Data Root 下创建（§5.2）
        std::fs::create_dir_all(self.data_root.app_data_dir(app_id))?;
        std::fs::create_dir_all(self.data_root.app_tmp_dir(app_id))?;

        // 2. 图标（best-effort）
        let icon_path = icon.and_then(|(bytes, ext)| {
            let p = self.data_root.app_icon_path(app_id, &ext);
            std::fs::write(&p, bytes)
                .ok()
                .map(|_| p.to_string_lossy().to_string())
        });

        // 3. 注册表
        let rec = AppRecord {
            app_id: app_id.to_string(),
            origin: m.origin.clone(),
            start_url: m.start_url.clone(),
            name: m.name.clone(),
            icon_path,
            manifest_snapshot: m.snapshot.clone(),
            manifest_hash: m.hash.clone(),
            declared_perms: m.declared_perms.clone(),
            created_at: now_ms(),
        };
        self.db.insert_app(&rec)?;

        // 4. 基线权限（安装即得，§6.1）
        for p in BASELINE_PERMS {
            self.db.set_perm(app_id, p, true)?;
        }

        // 5. 用户批准（仅限 declared 上限内，§6.4）
        for perm in approved {
            if m.declared_perms.iter().any(|d| d == perm) {
                self.db.set_perm(app_id, perm, true)?;
            }
        }

        // 6. 自有目录授权：apps/<app_id>/data（rw，安装时自动，§5.3）
        let own = DirGrant {
            grant_id: new_token(),
            app_id: app_id.to_string(),
            label: app_id.to_string(),
            rel_path: format!("apps/{app_id}/data"),
            mode: "rw".to_string(),
            source: "own".to_string(),
        };
        self.db.add_dir_grant(&own)?;
        Ok(())
    }

    /// 卸载：删注册表（级联清权限表与目录授权表）+ 删 App 私有目录。
    ///
    /// WebView2 存储分区的清理由调用方在窗口关闭后执行（见 `main`）。
    pub fn uninstall(&self, app_id: &str) -> Result<()> {
        self.db.delete_app(app_id)?;
        let _ = std::fs::remove_dir_all(self.data_root.app_dir(app_id));
        Ok(())
    }

    // ---------------- 权限管理（§6.6） ----------------

    /// 增删单个权限。仅允许在 declared 上限内授予；基线权限不可撤销。
    pub fn set_perm(&self, app_id: &str, perm: &str, granted: bool) -> Result<()> {
        let app = self
            .db
            .get_app(app_id)?
            .ok_or_else(|| anyhow::anyhow!("应用不存在"))?;
        let is_baseline = BASELINE_PERMS.contains(&perm);
        let declared = app.declared_perms.iter().any(|d| d == perm);
        if !is_baseline && !declared {
            anyhow::bail!("权限未在 manifest 中声明，无法授予: {perm}");
        }
        if is_baseline && !granted {
            anyhow::bail!("基线权限不可撤销: {perm}");
        }
        self.db.set_perm(app_id, perm, granted)
    }

    /// 一键全部撤销：清空期望权限与申请型目录授权，仅保留基线与自有目录。
    pub fn revoke_all(&self, app_id: &str) -> Result<()> {
        for (p, _) in REQUESTABLE_PERMS {
            self.db.set_perm(app_id, p, false)?;
        }
        for g in self.db.list_dir_grants(app_id)? {
            if g.source != "own" {
                self.db.remove_dir_grant(&g.grant_id)?;
            }
        }
        Ok(())
    }

    /// 新增一条申请型目录授权：壳在 Data Root 下创建 `shared/<slug>/`。
    pub fn add_dir_grant(&self, app_id: &str, slug: &str, mode: &str) -> Result<DirGrant> {
        if !self.db.has_grant(app_id, "fs.dir.request")? {
            anyhow::bail!("该应用未获得 fs.dir.request 权限");
        }
        let slug = validate_slug(slug).map_err(|e| anyhow::anyhow!(e))?;
        if self.db.find_dir_grant_by_label(app_id, &slug)?.is_some() {
            anyhow::bail!("目录已存在: {slug}");
        }
        let mode = if mode == "ro" { "ro" } else { "rw" };
        std::fs::create_dir_all(self.data_root.shared_app_dir(&slug))?;
        let g = DirGrant {
            grant_id: new_token(),
            app_id: app_id.to_string(),
            label: slug.clone(),
            rel_path: format!("shared/{slug}"),
            mode: mode.to_string(),
            source: "request".to_string(),
        };
        self.db.add_dir_grant(&g)?;
        Ok(g)
    }

    pub fn remove_dir_grant(&self, grant_id: &str) -> Result<()> {
        self.db.remove_dir_grant(grant_id)
    }

    // ---------------- 能力调用（§7.3 第 4/5 项） ----------------

    /// 执行一次经会话校验后的桥调用。
    pub fn app_call(
        &self,
        app_id: &str,
        origin: &str,
        cap: &str,
        args: &Value,
    ) -> Result<Value, CapError> {
        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());

        // §7.3-4：目标能力 ∈ granted_perms（每次现查授权表）
        if let Some(needed) = perm_for_cap(cap) {
            let granted = self.db.list_grants(app_id).map_err(eio)?;
            if !granted.iter().any(|p| p == needed) {
                return Err(CapError::new("EPERM", format!("缺少权限: {needed}")));
            }
        }

        // 目录申请是写操作，单独处理（§5.3 申请型目录）
        if cap == "fs.dir.request" {
            return self.dir_request(app_id, args);
        }

        // §7.3-5：参数落在目录授权作用域内
        let grants = self.db.list_dir_grants(app_id).map_err(eio)?;
        let granted = self.db.list_grants(app_id).map_err(eio)?;
        capability::execute(
            app_id,
            origin,
            &self.data_root.root,
            &grants,
            &granted,
            cap,
            args,
        )
    }

    /// 运行时目录申请（§5.3）：创建 `shared/<slug>/` 并授权给该 App。
    ///
    /// 安全边界：App 无法指定任意磁盘路径，只能在 Data Root 下创建受管子目录，
    /// 且必须已获得 `fs.dir.request` 权限（由上文 §7.3-4 校验）。
    fn dir_request(&self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let slug_raw = args
            .get("slug")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapError::new("EINVAL", "缺少 slug"))?;
        let slug = validate_slug(slug_raw).map_err(|e| CapError::new("EINVAL", e))?;
        let mode = match args.get("mode").and_then(|v| v.as_str()).unwrap_or("rw") {
            "ro" => "ro",
            _ => "rw",
        };

        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());

        // 幂等：已存在则直接复用
        if let Some(g) = self
            .db
            .find_dir_grant_by_label(app_id, &slug)
            .map_err(eio)?
        {
            return Ok(json!({ "grant_id": g.grant_id, "label": g.label, "mode": g.mode }));
        }

        std::fs::create_dir_all(self.data_root.shared_app_dir(&slug))
            .map_err(|e| CapError::new("EIO", format!("创建目录失败: {e}")))?;
        let g = DirGrant {
            grant_id: new_token(),
            app_id: app_id.to_string(),
            label: slug.clone(),
            rel_path: format!("shared/{slug}"),
            mode: mode.to_string(),
            source: "request".to_string(),
        };
        self.db.add_dir_grant(&g).map_err(eio)?;
        Ok(json!({ "grant_id": g.grant_id, "label": g.label, "mode": g.mode }))
    }

    // ---------------- 杂项 ----------------

    pub fn get_pref(&self, app_id: &str) -> Result<WindowPref> {
        Ok(self
            .db
            .get_pref(app_id)?
            .unwrap_or_else(|| WindowPref::default_for(app_id)))
    }

    pub fn save_pref(&self, p: &WindowPref) -> Result<()> {
        self.db.save_pref(p)
    }
}

/// 由 `origin + manifest.id` 派生稳定的 `app_id`（§4.2）。取哈希前 16 位十六进制。
pub fn derive_app_id(origin: &str, manifest_id: &str) -> String {
    let h = sha256_hex(format!("{origin}#{manifest_id}").as_bytes());
    h[..16].to_string()
}

/// 能力 → 所需权限（§7.3-4 的映射表）。
fn perm_for_cap(cap: &str) -> Option<&'static str> {
    match cap {
        "fs.dirs" | "fs.list" | "fs.read" | "fs.write" | "fs.mkdir" | "fs.remove" | "fs.stat" => {
            Some("fs.own")
        }
        "fs.dir.request" => Some("fs.dir.request"),
        _ => None,
    }
}

/// 基线权限的中文说明（权限详情页展示用）。
const BASELINE_VIEW: &[(&str, &str)] = &[
    ("window.render", "渲染自己的受控窗口"),
    ("fs.own", "读写应用私有目录 apps/<app_id>/data"),
    ("kv", "私域快存（IndexedDB / OPFS，浏览器同源策略天然隔离）"),
];

/// 把本地图标文件读成 data URL，供壳本地页（about:blank）展示。
fn icon_data_url(path: &str) -> Option<String> {
    let p = Path::new(path);
    let bytes = std::fs::read(p).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        _ => "image/png",
    };
    Some(format!("data:{mime};base64,{}", b64(&bytes)))
}
