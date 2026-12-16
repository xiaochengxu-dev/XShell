//! 壳内核：注册表 / 权限 / 目录授权 / 更新检测的业务逻辑，以及 §7.3 能力校验链的落地。
//!
//! 校验链中「token 合法 / origin 匹配 / 窗口实例匹配」三项依赖运行态（会话表、窗口表），
//! 由 `main` 中的窗口管理器完成；本模块负责「能力 ∈ granted_perms」与「参数落在目录授权
//! 作用域内」，并保证**每次调用现查授权表**（§6.4 撤销实时生效）。

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::audit::Audit;
use crate::capability::{self, CapError};
use crate::db::Db;
use crate::manifest::FetchedManifest;
use crate::model::{
    AppRecord, AppView, BASELINE_PERMS, DirGrant, DirGrantView, DirRequestSpec, PermView,
    REQUESTABLE_PERMS, WindowPref, family_of, perm_for_cap,
};
use crate::paths::DataRoot;
use crate::util::{b64, now_ms, sha256_hex, validate_slug};

/// 壳内核：持有 Data Root、数据库句柄与审计日志。
pub struct Core {
    pub data_root: DataRoot,
    pub db: Db,
    pub audit: Audit,
}

/// DataRoot 里「注册表之外」的一坨目录：卸载时保留了配置/数据、但还没重装的应用（§4.3）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct OrphanDir {
    pub app_id: String,
    /// `apps/<app_id>/` 的字节数；目录不存在为 None。
    pub data_bytes: Option<u64>,
    /// `webview/<app_id>/`（配置/本地存储）的字节数；目录不存在为 None。
    pub config_bytes: Option<u64>,
    /// 两个目录里最新的修改时间（ms）。
    pub modified_ms: u64,
}

/// 目录名守卫：残留目录的删除只接受"一个名字"，绝不接受路径。
fn safe_dir_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 递归算目录占用与最新修改时间；读不到的条目直接跳过（best-effort，不因一个坏文件整页失败）。
fn dir_usage(path: &Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut newest = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let Ok(meta) = ent.metadata() else { continue };
            if let Ok(modified) = meta.modified() {
                if let Ok(d) = modified.duration_since(std::time::UNIX_EPOCH) {
                    newest = newest.max(d.as_millis() as u64);
                }
            }
            if meta.is_dir() {
                stack.push(ent.path());
            } else {
                bytes += meta.len();
            }
        }
    }
    (bytes, newest)
}

impl Core {
    pub fn new(data_root: DataRoot) -> Result<Self> {
        data_root
            .init_layout()
            .context("初始化 Data Root 布局失败")?;
        let db = Db::open(&data_root.db_path())?;
        let audit = Audit::new(&data_root.root);
        Ok(Self {
            data_root,
            db,
            audit,
        })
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
                // 磁贴用短名（没声明就退回全名）；窗口标题仍走 rec.name。
                label: a.short_name.clone().unwrap_or_else(|| a.name.clone()),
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
                family: family_of(p).to_string(),
                baseline: true,
                declared: true,
                granted: granted.iter().any(|g| g == p),
            });
        }
        for (p, desc) in REQUESTABLE_PERMS {
            perms.push(PermView {
                perm: (*p).to_string(),
                desc: (*desc).to_string(),
                family: family_of(p).to_string(),
                baseline: false,
                declared: app.declared_perms.iter().any(|d| d == p),
                granted: granted.iter().any(|g| g == p),
            });
        }
        let dirs = self.db.list_dir_grants(app_id)?;
        Ok((perms, dirs))
    }

    /// 当前生效的权限集合（供窗口权限处理器实时查询）。
    pub fn granted(&self, app_id: &str) -> Result<HashSet<String>> {
        Ok(self
            .db
            .list_grants(app_id)?
            .into_iter()
            .collect::<HashSet<String>>())
    }

    // ---------------- 安装 / 卸载 ----------------

    /// 安装：注册一条记录 + 建目录 + 写权限表 + 授予自有目录 + 创建并授予申请目录。
    ///
    /// 原子性（§4.3）：任一步失败即回滚已建的目录与数据库行，避免半装中间态。
    pub fn install(
        &self,
        m: &FetchedManifest,
        app_id: &str,
        approved: &[String],
        dirs: &[DirRequestSpec],
        icon: Option<(Vec<u8>, String)>,
    ) -> Result<()> {
        if self.db.get_app(app_id)?.is_some() {
            anyhow::bail!("该应用已安装");
        }
        // 申请目录必须先获批 fs.dir.request（§6.5-3）。
        let dirs_permitted = m.declared_perms.iter().any(|p| p == "fs.dir.request")
            && approved.iter().any(|p| p == "fs.dir.request");
        if !dirs.is_empty() && !dirs_permitted {
            anyhow::bail!("未批准 fs.dir.request 权限，不能创建申请目录");
        }

        // 目录是"用户已有资产"的判据：装之前就存在 → 可能是上次卸载时保留的数据，回滚时不能删。
        let app_dir_existed = self.data_root.app_dir(app_id).exists();
        let result = self.install_inner(m, app_id, approved, dirs, icon);
        if result.is_err() {
            // 回滚：撤掉"这次安装加的东西"（注册表行 + 图标）；全新安装连目录一起清，
            // 但**已有目录必须留着**——里面可能是上次卸载时保留的用户数据（§4.3），安装失败不该连坐。
            let _ = self.db.delete_app(app_id);
            let _ = std::fs::remove_file(self.data_root.app_dir(app_id).join("icon.png"));
            if !app_dir_existed {
                let _ = std::fs::remove_dir_all(self.data_root.app_dir(app_id));
            }
        }
        result
    }

    fn install_inner(
        &self,
        m: &FetchedManifest,
        app_id: &str,
        approved: &[String],
        dirs: &[DirRequestSpec],
        icon: Option<(Vec<u8>, String)>,
    ) -> Result<()> {
        // 1. 目录：App 私有目录由壳在 Data Root 下创建（§5.2）
        std::fs::create_dir_all(self.data_root.app_data_dir(app_id))?;
        std::fs::create_dir_all(self.data_root.app_tmp_dir(app_id))?;

        // 2. 图标（best-effort）
        let icon_path = self.store_icon(app_id, icon);

        // 3. 注册表
        let rec = AppRecord {
            app_id: app_id.to_string(),
            origin: m.origin.clone(),
            start_url: m.start_url.clone(),
            name: m.name.clone(),
            short_name: m.short_name.clone(),
            icon_path,
            manifest_snapshot: m.snapshot.clone(),
            manifest_hash: m.hash.clone(),
            declared_perms: m.declared_perms.clone(),
            declared_hosts: m.net_hosts.clone(),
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
        let own = DirGrant::own(app_id);
        self.db.add_dir_grant(&own)?;

        // 7. 安装时申请的共享目录（§6.5-3）：同样由壳在 Data Root 下创建
        for spec in dirs {
            let g = self.create_shared_grant(app_id, &spec.slug, &spec.mode)?;
            self.audit.record(
                "dir.add",
                Some(app_id),
                json!({ "grant_id": g.grant_id, "rel_path": g.rel_path, "mode": g.mode }),
            );
        }

        self.audit.record(
            "install.commit",
            Some(app_id),
            json!({
                "name": rec.name,
                "origin": rec.origin,
                "declared_perms": rec.declared_perms,
                "declared_hosts": rec.declared_hosts,
                "granted_perms": approved,
                "dirs": dirs.iter().map(|d| d.slug.clone()).collect::<Vec<_>>(),
            }),
        );
        Ok(())
    }

    /// 落图标并返回新路径；换扩展名时删掉旧的 `icon.*`，避免窗口/面板继续取到旧文件。
    fn store_icon(&self, app_id: &str, icon: Option<(Vec<u8>, String)>) -> Option<String> {
        let (bytes, ext) = icon?;
        let path = self.data_root.app_icon_path(app_id, &ext);
        std::fs::write(&path, bytes).ok()?;
        if let Ok(entries) = std::fs::read_dir(self.data_root.app_dir(app_id)) {
            for entry in entries.flatten() {
                let old = entry.path();
                let is_icon = old
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.starts_with("icon."))
                    .unwrap_or(false);
                if is_icon && old != path {
                    let _ = std::fs::remove_file(old);
                }
            }
        }
        Some(path.to_string_lossy().to_string())
    }

    /// 权限变化后重新落库 manifest 快照（§15-3 / §17.3-1），并刷新图标。
    ///
    /// - 权限上限收敛：已不在新 declared 中的授权立即吊销；
    /// - `approved` 为 `Some` 时表示经过了再审批：declared 内按该清单授予 / 回收；
    /// - `approved` 为 `None` 时表示仅为内容更新：保留现有声明内授权。
    /// - `icon` 为 `Some` 时替换 `apps/<app_id>/icon.*`（manifest 换图标不再需要卸载重装）。
    pub fn update_manifest(
        &self,
        app_id: &str,
        m: &FetchedManifest,
        approved: Option<&[String]>,
        icon: Option<(Vec<u8>, String)>,
    ) -> Result<()> {
        let mut rec = self
            .db
            .get_app(app_id)?
            .ok_or_else(|| anyhow::anyhow!("应用不存在"))?;
        if rec.origin != m.origin {
            anyhow::bail!("manifest 的 origin 已变化，需卸载后重新安装");
        }

        let current = self.db.list_grants(app_id)?;

        // 1. 超出新 declared 上限的权限一律吊销（§6.4）
        for p in &current {
            if BASELINE_PERMS.contains(&p.as_str()) {
                continue;
            }
            if !m.declared_perms.iter().any(|d| d == p) {
                self.db.set_perm(app_id, p, false)?;
                self.audit.record(
                    "perm.revoke",
                    Some(app_id),
                    json!({ "perm": p, "reason": "no-longer-declared" }),
                );
            }
        }

        // 2. 再审批结果落地（预先勾选当前授权，故这里按清单整体覆盖）
        if let Some(list) = approved {
            for p in &m.declared_perms {
                let want = list.iter().any(|a| a == p);
                let had = current.iter().any(|c| c == p);
                if want && !had {
                    self.db.set_perm(app_id, p, true)?;
                    self.audit
                        .record("perm.grant", Some(app_id), json!({ "perm": p }));
                } else if !want && had {
                    self.db.set_perm(app_id, p, false)?;
                    self.audit
                        .record("perm.revoke", Some(app_id), json!({ "perm": p }));
                }
            }
        }

        // 3. fs.dir.request / fs.dir.external 失效 → 对应目录授权一并失效
        if !self.db.has_grant(app_id, "fs.dir.request")? {
            for g in self.db.list_dir_grants(app_id)? {
                if g.source == "request" {
                    self.db.remove_dir_grant(&g.grant_id)?;
                    self.audit.record(
                        "dir.remove",
                        Some(app_id),
                        json!({ "grant_id": g.grant_id, "rel_path": g.rel_path }),
                    );
                }
            }
        }
        if !self.db.has_grant(app_id, "fs.dir.external")? {
            for g in self.db.list_dir_grants(app_id)? {
                if g.is_external() {
                    self.db.remove_dir_grant(&g.grant_id)?;
                    self.audit.record(
                        "dir.revoke",
                        Some(app_id),
                        json!({ "grant_id": g.grant_id, "reason": "perm-no-longer-declared" }),
                    );
                }
            }
            self.db.delete_media_for_app(app_id)?;
            self.db.delete_remote_media_for_app(app_id)?;
        }

        // 4. 更新注册表内容
        rec.name = m.name.clone();
        rec.short_name = m.short_name.clone();
        rec.start_url = m.start_url.clone();
        rec.manifest_snapshot = m.snapshot.clone();
        rec.manifest_hash = m.hash.clone();
        rec.declared_perms = m.declared_perms.clone();
        rec.declared_hosts = m.net_hosts.clone();
        // 图标也属于「manifest 内容」：能下载到就一起换，下载失败保留旧图标。
        if let Some(path) = self.store_icon(app_id, icon) {
            rec.icon_path = Some(path);
        }
        self.db.update_app(&rec)?;

        self.audit.record(
            "manifest.update",
            Some(app_id),
            json!({
                "declared_perms": rec.declared_perms,
                "declared_hosts": rec.declared_hosts,
                "re_approved": approved.is_some(),
            }),
        );
        Ok(())
    }

    /// 卸载（§4.3）：删注册表（级联清权限表 / 目录授权表 / 浮层偏好 / 快捷键 / 媒体句柄）与应用图标。
    ///
    /// 目录策略（2026-12-05 起，见 §4.3「卸载语义」）：**默认保留** `apps/<app_id>/data/`——
    /// 那是用户的东西（曲库、文档、缓存、插件），卸载应用不该连坐；只有 `purge_data` 才整套删。
    /// WebView2 存储分区不在这里处理：它要求窗口先关掉，由调用方按 `purge_config` 决定。
    pub fn uninstall(&self, app_id: &str, purge_data: bool) -> Result<()> {
        self.db.delete_app(app_id)?;
        let app_dir = self.data_root.app_dir(app_id);
        // 图标属于"应用本身"，跟记录一起删；数据/临时目录按策略处理。
        let _ = std::fs::remove_file(app_dir.join("icon.png"));
        let _ = std::fs::remove_dir_all(self.data_root.app_tmp_dir(app_id));
        if purge_data {
            let _ = crate::page_secrets::delete_all(&self.data_root.root, app_id);
            crate::page_crypto::forget_app(app_id);
            let _ = std::fs::remove_dir_all(&app_dir);
        }
        self.audit.record(
            "uninstall",
            Some(app_id),
            json!({ "purge_data": purge_data }),
        );
        Ok(())
    }

    /// 列出 DataRoot 里注册表之外的目录（卸载时保留了配置/数据、但没重装的应用）。
    ///
    /// 只扫 `apps/` 与 `webview/`；跳过壳自己的 `_shell` 分区；已注册的应用不列。
    pub fn list_orphans(&self) -> Result<Vec<OrphanDir>> {
        let mut names: Vec<String> = Vec::new();
        for dir in [self.data_root.apps_dir(), self.data_root.webview_dir()] {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for ent in rd.flatten() {
                if !ent.path().is_dir() {
                    continue;
                }
                let name = ent.file_name().to_string_lossy().to_string();
                if name == "_shell" || !safe_dir_name(&name) || names.contains(&name) {
                    continue;
                }
                names.push(name);
            }
        }
        names.sort();

        let mut out = Vec::new();
        for app_id in names {
            if self.db.get_app(&app_id)?.is_some() {
                continue; // 还装着的应用不算残留
            }
            let data_dir = self.data_root.app_dir(&app_id);
            let config_dir = self.data_root.app_webview_dir(&app_id);
            let (data_bytes, data_at) = if data_dir.is_dir() {
                let (b, t) = dir_usage(&data_dir);
                (Some(b), t)
            } else {
                (None, 0)
            };
            let (config_bytes, config_at) = if config_dir.is_dir() {
                let (b, t) = dir_usage(&config_dir);
                (Some(b), t)
            } else {
                (None, 0)
            };
            out.push(OrphanDir {
                app_id,
                data_bytes,
                config_bytes,
                modified_ms: data_at.max(config_at),
            });
        }
        Ok(out)
    }

    /// 删除某个残留应用的配置 / 数据，返回释放的字节数。
    ///
    /// 只接受目录名（拒绝任何路径分隔符）；**仍注册着的应用会被拒绝**（要走 `uninstall`，
    /// 那里会先关窗口、再按勾选处理）。
    pub fn remove_orphan(
        &self,
        app_id: &str,
        remove_data: bool,
        remove_config: bool,
    ) -> Result<u64> {
        anyhow::ensure!(safe_dir_name(app_id), "目录名不合法");
        anyhow::ensure!(app_id != "_shell", "壳自己的存储分区不可在这里删除");
        anyhow::ensure!(
            self.db.get_app(app_id)?.is_none(),
            "该应用仍处于安装状态，请用「卸载」"
        );
        let mut freed = 0u64;
        if remove_data {
            let _ = crate::page_secrets::delete_all(&self.data_root.root, app_id);
            crate::page_crypto::forget_app(app_id);
            let p = self.data_root.app_dir(app_id);
            if p.is_dir() {
                freed += dir_usage(&p).0;
                std::fs::remove_dir_all(&p).with_context(|| format!("删除 {app_id} 数据失败"))?;
            }
        }
        if remove_config {
            let p = self.data_root.app_webview_dir(app_id);
            if p.is_dir() {
                freed += dir_usage(&p).0;
                std::fs::remove_dir_all(&p).with_context(|| format!("删除 {app_id} 配置失败"))?;
            }
        }
        self.audit.record(
            "orphan.remove",
            Some(app_id),
            json!({ "data": remove_data, "config": remove_config, "freed": freed }),
        );
        Ok(freed)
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
        self.db.set_perm(app_id, perm, granted)?;

        // 撤销 fs.dir.request 时，其名下的申请目录授权必须同步失效（§6.4 实时生效）。
        if perm == "fs.dir.request" && !granted {
            for g in self.db.list_dir_grants(app_id)? {
                if g.source == "request" {
                    self.db.remove_dir_grant(&g.grant_id)?;
                    self.audit.record(
                        "dir.remove",
                        Some(app_id),
                        json!({ "grant_id": g.grant_id, "rel_path": g.rel_path, "reason": "perm-revoked" }),
                    );
                }
            }
        }
        // 撤销 fs.dir.external → 外部目录授权与依赖它们的媒体句柄一并失效（R1 + R3）。
        if perm == "fs.dir.external" && !granted {
            for g in self.db.list_dir_grants(app_id)? {
                if g.is_external() {
                    self.db.remove_dir_grant(&g.grant_id)?;
                    self.audit.record(
                        "dir.revoke",
                        Some(app_id),
                        json!({ "grant_id": g.grant_id, "reason": "perm-revoked" }),
                    );
                }
            }
            self.db.delete_media_for_app(app_id)?;
            self.db.delete_remote_media_for_app(app_id)?;
        }
        if perm == "net.fetch" && !granted {
            self.db.delete_remote_media_for_app(app_id)?;
        }
        self.audit.record(
            if granted { "perm.grant" } else { "perm.revoke" },
            Some(app_id),
            json!({ "perm": perm }),
        );
        Ok(())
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
        // 运行时批准的网络主机与下载类型也一并收回。
        for h in self.db.list_net_hosts(app_id)? {
            self.db
                .remove_net_host(app_id, &h.host, h.port, &h.scheme)?;
        }
        for t in self.db.list_net_types(app_id)? {
            self.db.remove_net_type(app_id, &t.kind)?;
        }
        self.db.delete_media_for_app(app_id)?;
        self.db.delete_remote_media_for_app(app_id)?;
        self.audit
            .record("perm.revoke_all", Some(app_id), json!({}));
        Ok(())
    }

    /// 新增一条申请型目录授权：壳在 Data Root 下创建 `shared/<slug>/`。
    pub fn add_dir_grant(&self, app_id: &str, slug: &str, mode: &str) -> Result<DirGrant> {
        if !self.db.has_grant(app_id, "fs.dir.request")? {
            anyhow::bail!("该应用未获得 fs.dir.request 权限");
        }
        if self.db.find_dir_grant_by_label(app_id, slug)?.is_some() {
            anyhow::bail!("目录已存在: {slug}");
        }
        let g = self.create_shared_grant(app_id, slug, mode)?;
        self.audit.record(
            "dir.add",
            Some(app_id),
            json!({ "grant_id": g.grant_id, "rel_path": g.rel_path, "mode": g.mode }),
        );
        Ok(g)
    }

    /// 创建 `shared/<slug>/` 并写入授权记录（调用方负责权限判定）。
    fn create_shared_grant(&self, app_id: &str, slug: &str, mode: &str) -> Result<DirGrant> {
        let slug = validate_slug(slug).map_err(|e| anyhow::anyhow!(e))?;
        let mode = if mode == "ro" { "ro" } else { "rw" };
        std::fs::create_dir_all(self.data_root.shared_app_dir(&slug))?;
        let g = DirGrant::shared(app_id, &slug, mode);
        self.db.add_dir_grant(&g)?;
        Ok(g)
    }

    pub fn remove_dir_grant(&self, grant_id: &str) -> Result<()> {
        let owner = self
            .db
            .list_all_dir_grants()?
            .into_iter()
            .find(|g| g.grant_id == grant_id)
            .map(|g| (g.app_id, g.rel_path, g.source));
        self.db.remove_dir_grant(grant_id)?;
        // 依赖该目录的媒体句柄一并失效（R3：下次 Range 请求即 404）。
        self.db.delete_media_for_grant(grant_id)?;
        if let Some((app_id, rel_path, _)) = owner {
            self.audit.record(
                "dir.revoke",
                Some(&app_id),
                json!({ "grant_id": grant_id, "rel_path": rel_path }),
            );
        }
        Ok(())
    }

    /// R1：把用户亲自选择的外部目录挂成 grant（幂等：同 app 同绝对路径复用）。
    pub fn add_external_grant(
        &self,
        app_id: &str,
        host_root: &str,
        mode: &str,
    ) -> Result<DirGrant, CapError> {
        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
        if !self.db.has_grant(app_id, "fs.dir.external").map_err(eio)? {
            return Err(CapError::new("EPERM", "缺少权限: fs.dir.external"));
        }
        if self.db.get_app(app_id).map_err(eio)?.is_none() {
            return Err(CapError::new("ENOENT", "应用不存在"));
        }
        let path = std::path::Path::new(host_root);
        if !path.is_dir() {
            return Err(CapError::new("ENOENT", "所选目录不存在或不可访问"));
        }
        if let Some(g) = self
            .db
            .find_external_grant(app_id, host_root)
            .map_err(eio)?
        {
            return Ok(g);
        }
        let label = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("external")
            .to_string();
        let mode = if mode == "rw" { "rw" } else { "ro" };
        let g = DirGrant::external(app_id, &label, host_root, mode);
        self.db.add_dir_grant(&g).map_err(eio)?;
        self.audit.record(
            "dir.pick",
            Some(app_id),
            json!({
                "grant_id": g.grant_id,
                "root_kind": "external",
                "host_root": truncate(host_root, 120),
                "mode": g.mode,
            }),
        );
        Ok(g)
    }

    /// 面板用的目录视图（含绝对路径与 stale 标记；只在壳本地页出现）。
    pub fn dir_views(&self, app_id: &str) -> Result<Vec<DirGrantView>> {
        Ok(self
            .db
            .list_dir_grants(app_id)?
            .iter()
            .map(|g| DirGrantView::from_grant(g, &self.data_root.root))
            .collect())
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
        // 未知能力在门禁前就拒掉（EUNSUPPORTED），不要让它走到权限判定。
        if !crate::model::cap_known(cap) {
            self.audit.record(
                "bridge.deny",
                Some(app_id),
                json!({ "cap": cap, "code": "EUNSUPPORTED" }),
            );
            return Err(CapError::new("EUNSUPPORTED", format!("未知能力: {cap}")));
        }
        self.check_perm(app_id, cap)?;

        // 目录申请是写操作，单独处理（§5.3 申请型目录）
        let result = if cap == "fs.dir.request" {
            self.dir_request(app_id, args)
        } else if cap == "plugin.report" {
            self.report_plugin_inventory(app_id, args)
        } else {
            let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
            let grants = self.db.list_dir_grants(app_id).map_err(eio)?;
            let granted = self.db.list_grants(app_id).map_err(eio)?;
            let mut value = capability::execute(
                app_id,
                origin,
                &self.data_root.root,
                &grants,
                &granted,
                cap,
                args,
            )?;
            // v0.3：运行时批准的私有主机只对 App 可见（host/port/scheme，不含任何凭据）。
            if cap == "sys.info" {
                let hosts = self.db.list_net_hosts(app_id).map_err(eio)?;
                if let Some(map) = value.as_object_mut() {
                    map.insert(
                        "net_hosts".into(),
                        json!(hosts
                            .iter()
                            .map(|h| json!({ "host": h.host, "port": h.port, "scheme": h.scheme }))
                            .collect::<Vec<_>>()),
                    );
                    let types = self.db.list_net_types(app_id).map_err(eio)?;
                    map.insert(
                        "net_types".into(),
                        json!(types.iter().map(|t| t.kind.clone()).collect::<Vec<_>>()),
                    );
                }
            }
            Ok(value)
        };

        self.audit_bridge(app_id, cap, args, &result);
        result
    }

    /// App 报告的 L1（随 App 发版）插件清单；只保存 id/版本，用于备份恢复的缺失插件提示。
    fn report_plugin_inventory(&self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let items = args
            .get("plugins")
            .and_then(|v| v.as_array())
            .ok_or_else(|| CapError::new("EINVAL", "缺少 plugins 数组"))?;
        if items.len() > 64 {
            return Err(CapError::new("ETOOLARGE", "L1 插件清单最多 64 项"));
        }
        let mut out: Vec<Value> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for item in items {
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| CapError::new("EINVAL", "插件清单项缺少 id"))?;
            if !crate::pkg::valid_id(id) {
                return Err(CapError::new("EINVAL", format!("插件 id 不合法: {id}")));
            }
            if !seen.insert(id.to_string()) {
                return Err(CapError::new("EINVAL", format!("插件 id 重复: {id}")));
            }
            let version = item
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if version.len() > 64 {
                return Err(CapError::new("EINVAL", "插件版本号过长"));
            }
            out.push(json!({ "id": id, "version": version }));
        }
        let raw = serde_json::to_string(&out).map_err(|e| CapError::new("EIO", e.to_string()))?;
        self.db
            .set_meta(&format!("plugin.inventory.{app_id}"), &raw)
            .map_err(|e| CapError::new("EIO", e.to_string()))?;
        Ok(json!({ "count": out.len() }))
    }

    /// §7.3-4：目标能力 ∈ granted_perms（**每次现查**授权表，撤销实时生效）。
    ///
    /// 返回所需权限名（`None` 表示会话内即可）。供 `main` 里那些需要壳运行态
    /// （媒体句柄 / 浮层窗口 / 快捷键）的能力共用同一条门禁。
    pub fn check_perm(&self, app_id: &str, cap: &str) -> Result<Option<&'static str>, CapError> {
        let Some(needed) = perm_for_cap(cap) else {
            return Ok(None);
        };
        let granted = self
            .db
            .list_grants(app_id)
            .map_err(|e| CapError::new("EIO", e.to_string()))?;
        if !granted.iter().any(|p| p == needed) {
            self.audit.record(
                "bridge.deny",
                Some(app_id),
                json!({ "cap": cap, "code": "EPERM", "need": needed }),
            );
            return Err(CapError::new("EPERM", format!("缺少权限: {needed}")));
        }
        Ok(Some(needed))
    }

    /// 审计一次桥调用：只记元数据，绝不记录文件内容 / 事件正文（§17.2-4）。
    pub fn audit_bridge(
        &self,
        app_id: &str,
        cap: &str,
        args: &Value,
        result: &Result<Value, CapError>,
    ) {
        let mut detail = audit_args(args);
        detail["cap"] = json!(cap);
        match result {
            Ok(_) => detail["ok"] = json!(true),
            Err(e) => {
                detail["ok"] = json!(false);
                detail["code"] = json!(e.code);
            }
        }
        self.audit.record("bridge.call", Some(app_id), detail);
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
        let g = DirGrant::shared(app_id, &slug, mode);
        self.db.add_dir_grant(&g).map_err(eio)?;
        self.audit.record(
            "dir.request",
            Some(app_id),
            json!({ "grant_id": g.grant_id, "rel_path": g.rel_path, "mode": g.mode }),
        );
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

/// 能力 → 所需权限（§7.3-4 的映射表）由 model::CAPS 派生，避免两处漂移；
/// 见 docs/xshell-v0.2-能力契约.md §1-7。
/// 审计用的调用参数摘要（剔除正文，避免审计文件膨胀 / 泄露内容）。
fn audit_args(args: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in [
        "dir",
        "rel",
        "encoding",
        "slug",
        "mode",
        "recursive",
        "offset",
        "len",
        "name",
        "path",
        "accelerator",
        "action",
        "topic",
        "window_id",
        "grant_id",
        "media_id",
    ] {
        if let Some(v) = args.get(key) {
            out.insert(key.to_string(), v.clone());
        }
    }
    if let Some(data) = args.get("data").and_then(|v| v.as_str()) {
        out.insert("bytes".to_string(), json!(data.len()));
    }
    Value::Object(out)
}

/// 把长字符串截断到 `max` 个字符（按字符边界，不切坏 UTF-8）。
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect()
}

/// 基线权限的中文说明（权限详情页展示用）。
const BASELINE_VIEW: &[(&str, &str)] = &[
    ("window.render", "渲染自己的受控窗口"),
    ("fs.own", "读写应用私有目录 apps/<app_id>/data"),
    ("kv", "私域快存（IndexedDB / OPFS，浏览器同源策略天然隔离）"),
];

/// 把图标字节包成 data URL（壳本地页只认 data: / 本地来源，不让特权页面去拉远程图）。
pub(crate) fn icon_bytes_data_url(bytes: &[u8], ext: &str) -> String {
    let ext = ext.to_ascii_lowercase();
    let mime = match ext.as_str() {
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        _ => "image/png",
    };
    format!("data:{mime};base64,{}", b64(bytes))
}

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
    Some(icon_bytes_data_url(&bytes, &ext))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DirRequestSpec;
    use crate::paths::DataRoot;
    use crate::util::{new_token, sha256_hex};

    /// 测试用 manifest 原文快照。
    const SNAPSHOT: &str = "{\"name\":\"测试应用\"}";

    struct Env {
        core: Core,
        root: std::path::PathBuf,
    }

    impl Env {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("xshell-core-{}", new_token()));
            std::fs::create_dir_all(&root).unwrap();
            let core = Core::new(DataRoot::new(root.clone())).unwrap();
            Self { core, root }
        }
    }

    impl Drop for Env {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn manifest(origin: &str, declared: &[&str]) -> FetchedManifest {
        FetchedManifest {
            manifest_url: format!("{origin}/manifest.webmanifest"),
            id: Some("id-1".into()),
            origin: origin.into(),
            start_url: format!("{origin}/"),
            name: "测试应用".into(),
            short_name: None,
            declared_perms: declared.iter().map(|s| s.to_string()).collect(),
            net_hosts: vec![],
            unknown_perms: vec![],
            icon_url: None,
            snapshot: SNAPSHOT.to_string(),
            hash: sha256_hex(SNAPSHOT.as_bytes()),
            min_shell_version: None,
        }
    }

    fn own_grant(core: &Core, app_id: &str) -> DirGrant {
        core.db
            .list_dir_grants(app_id)
            .unwrap()
            .into_iter()
            .find(|g| g.source == "own")
            .unwrap()
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn install_grants_baseline_own_dir_and_requested_dirs() {
        let env = Env::new();
        let dirs = vec![DirRequestSpec {
            slug: "music".into(),
            mode: "rw".into(),
        }];
        env.core
            .install(
                &manifest("https://example.com", &["fs.dir.request"]),
                "app-1",
                &strings(&["fs.dir.request"]),
                &dirs,
                None,
            )
            .unwrap();

        let rec = env.core.db.get_app("app-1").unwrap().unwrap();
        assert_eq!(rec.origin, "https://example.com");
        assert_eq!(rec.declared_perms, strings(&["fs.dir.request"]));

        let granted = env.core.db.list_grants("app-1").unwrap();
        for p in crate::model::BASELINE_PERMS {
            assert!(granted.iter().any(|g| g == p), "缺少基线权限 {p}");
        }
        assert!(granted.iter().any(|g| g == "fs.dir.request"));

        let dirs_in_db = env.core.db.list_dir_grants("app-1").unwrap();
        assert_eq!(dirs_in_db.len(), 2);
        assert!(dirs_in_db.iter().any(|g| g.rel_path == "apps/app-1/data"));
        assert!(dirs_in_db.iter().any(|g| g.rel_path == "shared/music"));

        // 目录由壳在 Data Root 下真实创建（§5.2）。
        assert!(env.root.join("apps/app-1/data").is_dir());
        assert!(env.root.join("shared/music").is_dir());
    }

    #[test]
    fn install_rejects_dirs_without_permission() {
        let env = Env::new();
        let dirs = vec![DirRequestSpec {
            slug: "music".into(),
            mode: "rw".into(),
        }];
        let err = env
            .core
            .install(
                &manifest("https://example.com", &["fs.dir.request"]),
                "app-1",
                &[],
                &dirs,
                None,
            )
            .unwrap_err();
        assert!(err.to_string().contains("fs.dir.request"));
        assert!(env.core.db.get_app("app-1").unwrap().is_none());
    }

    #[test]
    fn install_rolls_back_on_invalid_dir_slug() {
        let env = Env::new();
        let dirs = vec![DirRequestSpec {
            slug: "bad slug".into(),
            mode: "rw".into(),
        }];
        assert!(
            env.core
                .install(
                    &manifest("https://example.com", &["fs.dir.request"]),
                    "app-rollback",
                    &strings(&["fs.dir.request"]),
                    &dirs,
                    None,
                )
                .is_err()
        );
        // 失败不得留下半装中间态（§4.3）。
        assert!(env.core.db.get_app("app-rollback").unwrap().is_none());
        assert!(!env.root.join("apps/app-rollback").exists());
        assert!(env.core.db.list_grants("app-rollback").unwrap().is_empty());
    }

    /// 上次卸载保留的数据不能被"这次安装失败"连坐删掉。
    #[test]
    fn install_rollback_keeps_preserved_data_dir() {
        let env = Env::new();
        let keep = env.root.join("apps/app-keep/data/library.json");
        std::fs::create_dir_all(keep.parent().unwrap()).unwrap();
        std::fs::write(&keep, "{\"kept\":true}").unwrap();

        let dirs = vec![DirRequestSpec {
            slug: "bad slug".into(),
            mode: "rw".into(),
        }];
        assert!(
            env.core
                .install(
                    &manifest("https://example.com", &["fs.dir.request"]),
                    "app-keep",
                    &strings(&["fs.dir.request"]),
                    &dirs,
                    None,
                )
                .is_err()
        );
        assert!(env.core.db.get_app("app-keep").unwrap().is_none());
        // 已有目录 = 用户资产：回滚只撤注册行，不删文件
        assert_eq!(std::fs::read_to_string(&keep).unwrap(), "{\"kept\":true}");
    }

    #[test]
    fn set_perm_respects_declared_upper_bound() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &["notify"]),
                "app-1",
                &[],
                &[],
                None,
            )
            .unwrap();

        // 未声明 → 不能授予（§6.4）。
        assert!(env.core.set_perm("app-1", "clipboard", true).is_err());
        assert!(env.core.set_perm("app-1", "notify", true).is_ok());
        // 基线不可撤销。
        assert!(env.core.set_perm("app-1", "fs.own", false).is_err());
    }

    #[test]
    fn revoking_dir_request_drops_request_grants() {
        let env = Env::new();
        let dirs = vec![DirRequestSpec {
            slug: "music".into(),
            mode: "rw".into(),
        }];
        env.core
            .install(
                &manifest("https://example.com", &["fs.dir.request"]),
                "app-1",
                &strings(&["fs.dir.request"]),
                &dirs,
                None,
            )
            .unwrap();
        env.core.set_perm("app-1", "fs.dir.request", false).unwrap();

        let dirs_in_db = env.core.db.list_dir_grants("app-1").unwrap();
        assert_eq!(dirs_in_db.len(), 1);
        assert_eq!(dirs_in_db[0].source, "own");
        // 授权记录消失但目录仍在（shared 目录可能被其他 App 共享）。
        assert!(env.root.join("shared/music").is_dir());
    }

    #[test]
    fn revoke_all_keeps_baseline_and_own_dir() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &["notify", "fs.dir.request"]),
                "app-1",
                &strings(&["notify", "fs.dir.request"]),
                &[DirRequestSpec {
                    slug: "music".into(),
                    mode: "rw".into(),
                }],
                None,
            )
            .unwrap();
        env.core.revoke_all("app-1").unwrap();

        let granted = env.core.db.list_grants("app-1").unwrap();
        assert!(granted.iter().any(|p| p == "fs.own"));
        assert!(!granted.iter().any(|p| p == "notify"));
        assert!(!granted.iter().any(|p| p == "fs.dir.request"));

        let dirs = env.core.db.list_dir_grants("app-1").unwrap();
        assert_eq!(dirs.len(), 1);
        assert_eq!(dirs[0].source, "own");
    }

    #[test]
    fn uninstall_removes_rows_and_cascades() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &["fs.dir.request"]),
                "app-1",
                &strings(&["fs.dir.request"]),
                &[DirRequestSpec {
                    slug: "music".into(),
                    mode: "rw".into(),
                }],
                None,
            )
            .unwrap();
        assert!(env.root.join("apps/app-1/data").is_dir());

        env.core.uninstall("app-1", false).unwrap();
        assert!(env.core.db.get_app("app-1").unwrap().is_none());
        assert!(env.core.db.list_grants("app-1").unwrap().is_empty());
        assert!(env.core.db.list_dir_grants("app-1").unwrap().is_empty());
    }

    #[test]
    fn uninstall_keeps_app_data_by_default() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &[]),
                "app-1",
                &[],
                &[],
                None,
            )
            .unwrap();
        std::fs::write(env.root.join("apps/app-1/data/library.json"), "{\"a\":1}").unwrap();

        env.core.uninstall("app-1", false).unwrap();

        // 注册信息（应用本体）没了，数据还在
        assert!(env.core.db.get_app("app-1").unwrap().is_none());
        assert!(env.root.join("apps/app-1/data/library.json").is_file());
        // 临时目录属于缓存，卸载即清
        assert!(!env.root.join("apps/app-1/tmp").exists());
    }

    #[test]
    fn uninstall_purge_data_removes_app_dir() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &[]),
                "app-1",
                &[],
                &[],
                None,
            )
            .unwrap();
        std::fs::write(env.root.join("apps/app-1/data/library.json"), "{}").unwrap();

        env.core.uninstall("app-1", true).unwrap();

        assert!(!env.root.join("apps/app-1").exists());
    }

    /// 需求：卸载时保留的数据，重装同一个 app_id 之后必须还能读（fs.own 授权重建到同一路径）。
    #[test]
    fn reinstall_after_keep_can_read_preserved_data() {
        let env = Env::new();
        let m = manifest("https://example.com", &[]);
        env.core.install(&m, "app-1", &[], &[], None).unwrap();
        let own = own_grant(&env.core, "app-1");
        env.core
            .app_call(
                "app-1",
                "https://example.com",
                "fs.write",
                &json!({ "dir": own.grant_id, "rel": "library.json", "data": "{\"kept\":true}" }),
            )
            .unwrap();
        env.core.uninstall("app-1", false).unwrap();

        env.core.install(&m, "app-1", &[], &[], None).unwrap();
        let own2 = own_grant(&env.core, "app-1");
        let read = env
            .core
            .app_call(
                "app-1",
                "https://example.com",
                "fs.read",
                &json!({ "dir": own2.grant_id, "rel": "library.json" }),
            )
            .unwrap();
        assert_eq!(read["data"], "{\"kept\":true}");
    }

    #[test]
    fn list_orphans_only_reports_unregistered_dirs() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &[]),
                "app-1",
                &[],
                &[],
                None,
            )
            .unwrap();
        // 一个"卸载时保留了数据"的应用：注册表里没有，但两个目录都在
        let orphan = "0123456789abcdef";
        std::fs::create_dir_all(env.root.join(format!("apps/{orphan}/data/notes"))).unwrap();
        std::fs::write(
            env.root.join(format!("apps/{orphan}/data/notes/a.txt")),
            "12345",
        )
        .unwrap();
        std::fs::create_dir_all(env.root.join(format!("webview/{orphan}/EBWebView"))).unwrap();
        std::fs::write(
            env.root.join(format!("webview/{orphan}/EBWebView/x")),
            "123",
        )
        .unwrap();
        // 壳自己的分区不该被当成残留
        std::fs::create_dir_all(env.root.join("webview/_shell/EBWebView")).unwrap();

        let list = env.core.list_orphans().unwrap();
        assert_eq!(list.len(), 1, "只应列出注册表之外的目录");
        let o = &list[0];
        assert_eq!(o.app_id, orphan);
        assert_eq!(o.data_bytes, Some(5));
        assert_eq!(o.config_bytes, Some(3));
        assert!(o.modified_ms > 0);
    }

    #[test]
    fn remove_orphan_deletes_only_selected_parts() {
        let env = Env::new();
        let orphan = "abcdef0123456789";
        std::fs::create_dir_all(env.root.join(format!("apps/{orphan}/data"))).unwrap();
        std::fs::write(env.root.join(format!("apps/{orphan}/data/a.bin")), [0u8; 8]).unwrap();
        std::fs::create_dir_all(env.root.join(format!("webview/{orphan}"))).unwrap();
        std::fs::write(env.root.join(format!("webview/{orphan}/b.bin")), [0u8; 4]).unwrap();

        let freed = env.core.remove_orphan(orphan, true, false).unwrap();
        assert_eq!(freed, 8);
        assert!(!env.root.join(format!("apps/{orphan}")).exists());
        assert!(
            env.root.join(format!("webview/{orphan}")).exists(),
            "没勾配置就别删"
        );

        let freed = env.core.remove_orphan(orphan, false, true).unwrap();
        assert_eq!(freed, 4);
        assert!(!env.root.join(format!("webview/{orphan}")).exists());
        assert!(env.core.list_orphans().unwrap().is_empty());
    }

    #[test]
    fn remove_orphan_rejects_registered_app_and_unsafe_names() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &[]),
                "app-1",
                &[],
                &[],
                None,
            )
            .unwrap();
        assert!(
            env.core.remove_orphan("app-1", true, true).is_err(),
            "还装着的应用必须走卸载，不能从这里删"
        );
        assert!(env.core.remove_orphan("../etc", true, true).is_err());
        assert!(env.core.remove_orphan("_shell", true, true).is_err());
    }

    #[test]
    fn app_call_writes_and_reads_inside_own_dir() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &[]),
                "app-1",
                &[],
                &[],
                None,
            )
            .unwrap();
        let own = own_grant(&env.core, "app-1");

        let w = env
            .core
            .app_call(
                "app-1",
                "https://example.com",
                "fs.write",
                &json!({ "dir": own.grant_id, "rel": "notes/hi.txt", "data": "hello" }),
            )
            .unwrap();
        assert_eq!(w["size"], 5);
        let on_disk =
            std::fs::read_to_string(env.root.join("apps/app-1/data/notes/hi.txt")).unwrap();
        assert_eq!(on_disk, "hello");

        let r = env
            .core
            .app_call(
                "app-1",
                "https://example.com",
                "fs.read",
                &json!({ "dir": own.grant_id, "rel": "notes/hi.txt" }),
            )
            .unwrap();
        assert_eq!(r["data"], "hello");
    }

    #[test]
    fn app_call_denies_capability_without_grant() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &["fs.dir.request"]),
                "app-1",
                &[],
                &[],
                None,
            )
            .unwrap();
        let err = env
            .core
            .app_call(
                "app-1",
                "https://example.com",
                "fs.dir.request",
                &json!({ "slug": "demo" }),
            )
            .unwrap_err();
        assert_eq!(err.code, "EPERM");
        assert!(!env.root.join("shared/demo").exists());
    }

    #[test]
    fn dir_request_is_idempotent() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &["fs.dir.request"]),
                "app-1",
                &strings(&["fs.dir.request"]),
                &[],
                None,
            )
            .unwrap();
        let a = env
            .core
            .app_call(
                "app-1",
                "https://example.com",
                "fs.dir.request",
                &json!({ "slug": "demo" }),
            )
            .unwrap();
        let b = env
            .core
            .app_call(
                "app-1",
                "https://example.com",
                "fs.dir.request",
                &json!({ "slug": "demo", "mode": "rw" }),
            )
            .unwrap();
        assert_eq!(a["grant_id"], b["grant_id"]);
        assert_eq!(env.core.db.list_dir_grants("app-1").unwrap().len(), 2);
    }

    #[test]
    fn update_manifest_grants_new_declared_perms() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &["fs.dir.request"]),
                "app-1",
                &strings(&["fs.dir.request"]),
                &[],
                None,
            )
            .unwrap();

        let next = manifest("https://example.com", &["fs.dir.request", "notify"]);
        env.core
            .update_manifest(
                "app-1",
                &next,
                Some(&strings(&["fs.dir.request", "notify"])),
                None,
            )
            .unwrap();

        let granted = env.core.db.list_grants("app-1").unwrap();
        assert!(granted.iter().any(|p| p == "notify"));
        let rec = env.core.db.get_app("app-1").unwrap().unwrap();
        assert_eq!(rec.declared_perms, strings(&["fs.dir.request", "notify"]));
        assert_eq!(rec.manifest_hash, next.hash);
    }

    #[test]
    fn update_manifest_shrinks_permissions_and_dirs() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &["fs.dir.request"]),
                "app-1",
                &strings(&["fs.dir.request"]),
                &[DirRequestSpec {
                    slug: "music".into(),
                    mode: "rw".into(),
                }],
                None,
            )
            .unwrap();

        // manifest 收缩到不再声明任何期望权限。
        env.core
            .update_manifest("app-1", &manifest("https://example.com", &[]), None, None)
            .unwrap();

        let granted = env.core.db.list_grants("app-1").unwrap();
        assert!(!granted.iter().any(|p| p == "fs.dir.request"));
        let dirs = env.core.db.list_dir_grants("app-1").unwrap();
        assert_eq!(dirs.len(), 1, "申请型目录授权应随权限失效");
        assert_eq!(dirs[0].source, "own");
        let rec = env.core.db.get_app("app-1").unwrap().unwrap();
        assert!(rec.declared_perms.is_empty());
    }

    #[test]
    fn install_and_update_persist_declared_hosts() {
        let env = Env::new();
        let mut m = manifest("https://example.com", &["net.download"]);
        m.net_hosts = vec!["*.cdn.example".into()];
        env.core
            .install(&m, "app-1", &strings(&["net.download"]), &[], None)
            .unwrap();
        let rec = env.core.db.get_app("app-1").unwrap().unwrap();
        assert_eq!(rec.declared_hosts, vec!["*.cdn.example"]);

        let mut next = manifest("https://example.com", &["net.download"]);
        next.net_hosts = vec!["*.cdn.example".into(), "other.example".into()];
        env.core
            .update_manifest("app-1", &next, Some(&strings(&["net.download"])), None)
            .unwrap();
        let rec = env.core.db.get_app("app-1").unwrap().unwrap();
        assert_eq!(
            rec.declared_hosts,
            vec!["*.cdn.example".to_string(), "other.example".to_string()]
        );
    }

    #[test]
    fn update_manifest_replaces_icon_and_removes_old_ext() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &[]),
                "app-1",
                &[],
                &[],
                Some((b"svg-old".to_vec(), "svg".into())),
            )
            .unwrap();
        let rec = env.core.db.get_app("app-1").unwrap().unwrap();
        let old = rec.icon_path.clone().unwrap();
        assert!(old.ends_with("icon.svg"));

        env.core
            .update_manifest(
                "app-1",
                &manifest("https://example.com", &[]),
                None,
                Some((b"png-new".to_vec(), "png".into())),
            )
            .unwrap();

        let rec = env.core.db.get_app("app-1").unwrap().unwrap();
        let new = rec.icon_path.clone().unwrap();
        assert!(new.ends_with("icon.png"), "icon_path = {new}");
        assert_eq!(std::fs::read(&new).unwrap(), b"png-new");
        assert!(
            !std::path::Path::new(&old).exists(),
            "旧扩展名的图标应被删掉"
        );
    }

    #[test]
    fn update_manifest_keeps_old_icon_when_download_fails() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &[]),
                "app-1",
                &[],
                &[],
                Some((b"svg-old".to_vec(), "svg".into())),
            )
            .unwrap();
        let before = env.core.db.get_app("app-1").unwrap().unwrap().icon_path;

        // 拿不到图标时（None）不应该把已有图标清掉。
        env.core
            .update_manifest("app-1", &manifest("https://example.com", &[]), None, None)
            .unwrap();
        let after = env.core.db.get_app("app-1").unwrap().unwrap().icon_path;
        assert_eq!(before, after);
    }

    #[test]
    fn update_manifest_rejects_origin_change() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &[]),
                "app-1",
                &[],
                &[],
                None,
            )
            .unwrap();
        assert!(
            env.core
                .update_manifest("app-1", &manifest("https://evil.example", &[]), None, None)
                .is_err()
        );
    }

    #[test]
    fn app_id_is_stable_and_origin_scoped() {
        let a = derive_app_id("https://example.com", "id-1");
        let b = derive_app_id("https://example.com", "id-1");
        let c = derive_app_id("https://example.com", "id-2");
        let d = derive_app_id("https://other.example", "id-1");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert_eq!(a.len(), 16);
    }

    #[test]
    fn perm_views_expose_declared_and_granted() {
        let env = Env::new();
        env.core
            .install(
                &manifest("https://example.com", &["notify"]),
                "app-1",
                &strings(&["notify"]),
                &[],
                None,
            )
            .unwrap();
        let (perms, dirs) = env.core.perm_views("app-1").unwrap();
        let notify = perms.iter().find(|p| p.perm == "notify").unwrap();
        assert!(notify.declared);
        assert!(notify.granted);
        let clipboard = perms.iter().find(|p| p.perm == "clipboard").unwrap();
        assert!(!clipboard.declared);
        assert!(!clipboard.granted);
        assert_eq!(dirs.len(), 1);
    }

    /// 磁贴显示名：manifest 的 short_name 优先，没声明时退回全名（窗口标题始终用全名）。
    #[test]
    fn list_views_label_prefers_short_name() {
        let env = Env::new();
        let mut m = manifest("https://ui.example", &[]);
        m.name = "Xiaochengxu Dev UI".into();
        m.short_name = Some("XUI".into());
        env.core.install(&m, "app-1", &[], &[], None).unwrap();

        let views = env.core.list_views(&HashSet::new()).unwrap();
        assert_eq!(views[0].label, "XUI");
        assert_eq!(views[0].name, "Xiaochengxu Dev UI");

        // 没有 short_name 的旧应用：仍显示全名，不会变成空白。
        let mut bare = manifest("https://other.example", &[]);
        bare.name = "完整名字".into();
        bare.short_name = None;
        env.core.install(&bare, "app-2", &[], &[], None).unwrap();
        let views = env.core.list_views(&HashSet::new()).unwrap();
        let other = views.iter().find(|v| v.app_id == "app-2").unwrap();
        assert_eq!(other.label, "完整名字");
    }

    #[test]
    fn plugin_report_persists_l1_inventory_and_validates() {
        let env = Env::new();
        let r = env
            .core
            .report_plugin_inventory(
                "app-1",
                &json!({
                    "plugins": [
                        { "id": "subsonic", "version": "1.0.0" },
                        { "id": "itunes" }
                    ]
                }),
            )
            .unwrap();
        assert_eq!(r["count"], 2);
        let raw = env
            .core
            .db
            .get_meta("plugin.inventory.app-1")
            .unwrap()
            .unwrap();
        let items: Vec<Value> = serde_json::from_str(&raw).unwrap();
        assert_eq!(items[0]["id"], "subsonic");
        assert_eq!(items[1]["id"], "itunes");
        assert!(
            env.core
                .report_plugin_inventory("app-1", &json!({"plugins": [{"id": "Bad Id"}]}))
                .is_err()
        );
        assert!(
            env.core
                .report_plugin_inventory("app-1", &json!({"plugins": [{"id": "x"}, {"id": "x"}]}))
                .is_err()
        );
    }
}
