//! `.xplugin` 包：固定结构 + 文件清单 sha256 + 原子落位（bridge 0.5 起）。
//!
//! 只做四件事：**校验**（结构/白名单/哈希）、**落位**（原子替换）、**列出**、**移除**。
//! 不做签名（P1 再加）、不做网络下载（由调用方先拿到本地路径）。
//!
//! 包结构（严格）：
//! ```text
//! foo-1.2.0.xplugin
//! ├─ plugin.lock.json   元数据 + 每个文件的 sha256（唯一真相）
//! ├─ plugin.json
//! ├─ main.js
//! ├─ svc/<name>.exe     可选：随包携带的本机服务（只许在 svc/ 下）
//! └─ SIGNATURE          可选：P1 的 detached 签名（本版忽略）
//! ```

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// 单包上限（含随包 exe）。
pub const MAX_PKG_BYTES: u64 = 64 * 1024 * 1024;
/// 包内文件数上限。
pub const MAX_FILES: usize = 200;
/// 允许的后缀；`exe` 只允许出现在 `svc/` 下。
const ALLOWED_EXTS: &[&str] = &[
    "json", "js", "md", "txt", "png", "svg", "css", "woff2", "exe",
];

#[derive(Debug, Deserialize)]
pub struct Lock {
    pub format: u32,
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub api: Option<u32>,
    #[serde(default)]
    pub min_shell: Option<String>,
    #[serde(default)]
    pub files: Vec<LockFile>,
}

#[derive(Debug, Deserialize)]
pub struct LockFile {
    pub path: String,
    pub sha256: String,
    #[serde(default)]
    pub size: Option<u64>,
}

/// 校验结果：安装/列出都用它。
pub struct Verified {
    pub lock: Lock,
    pub total_bytes: u64,
    /// 已确认落地的文件（相对路径, 绝对路径, sha256）
    pub files: Vec<(String, PathBuf, String)>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// 包内相对路径的硬规则：相对、无 `..`、无盘符、后缀白名单、exe 只在 svc/。
fn check_rel_path(rel: &str) -> Result<(), String> {
    if rel.is_empty() {
        return Err("文件路径为空".into());
    }
    if rel.contains('\\') {
        return Err(format!("路径必须用 `/`：{rel}"));
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return Err(format!("不允许绝对路径：{rel}"));
    }
    for c in p.components() {
        match c {
            Component::Normal(_) => {}
            Component::CurDir => {}
            _ => return Err(format!("不允许的路径片段（.. / 根 / 前缀）：{rel}")),
        }
    }
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !ALLOWED_EXTS.contains(&ext.as_str()) {
        return Err(format!("不允许的后缀 .{ext}：{rel}"));
    }
    let in_svc = p
        .components()
        .next()
        .map(|c| c.as_os_str().eq_ignore_ascii_case("svc"))
        .unwrap_or(false);
    if ext == "exe" && !in_svc {
        return Err(format!("exe 只允许放在 svc/ 下：{rel}"));
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .next()
            .map(|c| c.is_ascii_lowercase())
            .unwrap_or(false)
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// 解压 + 逐文件校验到 `stage` 目录；成功返回清单。
fn extract_verified(pkg: &Path, stage: &Path) -> Result<Verified, String> {
    let meta = fs::metadata(pkg).map_err(|e| format!("读不到包：{e}"))?;
    if !meta.is_file() {
        return Err("不是一个文件".into());
    }
    if meta.len() > MAX_PKG_BYTES {
        return Err(format!("包超过 {} MiB 上限", MAX_PKG_BYTES / 1024 / 1024));
    }

    let file = fs::File::open(pkg).map_err(|e| format!("打开失败：{e}"))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("不是合法的 zip：{e}"))?;
    if zip.len() > MAX_FILES + 8 {
        return Err(format!("条目过多（>{}）", MAX_FILES + 8));
    }

    let mut lock_text = None;
    let mut entries: Vec<String> = Vec::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| format!("读条目失败：{e}"))?;
        if f.is_dir() {
            continue;
        }
        let name = f
            .name()
            .map_err(|e| format!("读条目名失败：{e}"))?
            .to_string();
        if name == "plugin.lock.json" {
            let mut s = String::new();
            f.read_to_string(&mut s)
                .map_err(|_| "lock 不是 UTF-8".to_string())?;
            lock_text = Some(s);
            continue;
        }
        entries.push(name);
    }

    let lock_text = lock_text.ok_or("缺 plugin.lock.json（包必须带清单）")?;
    let lock: Lock = serde_json::from_str(&lock_text).map_err(|e| format!("lock 解析失败：{e}"))?;

    if lock.format != 1 {
        return Err(format!("不支持的包格式版本 {}（本版只认 1）", lock.format));
    }
    if !valid_id(&lock.id) {
        return Err(format!("id 不合法：{}", lock.id));
    }
    if let Some(scope) = &lock.scope {
        if scope != "app" && scope != "shared" {
            return Err(format!("scope 只能是 app / shared：{scope}"));
        }
    }
    if let Some(api) = lock.api {
        if api != 1 {
            return Err(format!("api 版本不兼容：{api}（本版只支持 1）"));
        }
    }
    if let Some(min) = &lock.min_shell {
        if !crate::manifest::version_ge(crate::model::SHELL_VERSION, min) {
            return Err(format!(
                "这个包要求 XShell ≥ {min}（当前 {}），请先升级壳",
                crate::model::SHELL_VERSION
            ));
        }
    }
    if lock.files.is_empty() {
        return Err("lock 里没有任何文件".into());
    }
    if lock.files.len() > MAX_FILES {
        return Err(format!("文件数超过上限 {}", MAX_FILES));
    }

    // 清单必须与包内条目一一对应（多出来的就是夹带）
    let listed: HashSet<&str> = lock.files.iter().map(|f| f.path.as_str()).collect();
    if !listed.contains("plugin.json") || !listed.contains("main.js") {
        return Err("包必须包含 plugin.json 与 main.js".into());
    }
    for e in &entries {
        if !listed.contains(e.as_str()) {
            return Err(format!("包里有清单之外的文件：{e}"));
        }
    }

    fs::create_dir_all(stage).map_err(|e| format!("建暂存目录失败：{e}"))?;
    let mut out = Vec::new();
    let mut total = 0u64;
    for lf in &lock.files {
        check_rel_path(&lf.path)?;
        let name = lf.path.clone();
        let mut entry = zip
            .by_name(&name)
            .map_err(|_| format!("清单里的文件在包内不存在：{name}"))?;
        let mut buf = Vec::new();
        entry
            .read_to_end(&mut buf)
            .map_err(|e| format!("读 {name} 失败：{e}"))?;
        if let Some(want) = lf.size {
            if buf.len() as u64 != want {
                return Err(format!(
                    "{name} 大小不符（期望 {want}，实际 {}）",
                    buf.len()
                ));
            }
        }
        let got = sha256_hex(&buf);
        if !got.eq_ignore_ascii_case(&lf.sha256) {
            return Err(format!(
                "{name} sha256 不符（期望 {}，实际 {got}）",
                lf.sha256
            ));
        }
        let dst = stage.join(Path::new(&name));
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
        }
        fs::write(&dst, &buf).map_err(|e| format!("写 {name} 失败：{e}"))?;
        total += buf.len() as u64;
        out.push((name, dst, got));
        drop(entry);
    }

    Ok(Verified {
        lock,
        total_bytes: total,
        files: out,
    })
}

/// 校验（不落位）。返回人类可读的摘要。
pub fn verify(pkg: &Path) -> Result<(Verified, String), String> {
    let stage = std::env::temp_dir().join(format!("xshell-pkg-verify-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    let v = extract_verified(pkg, &stage)?;
    let msg = format!(
        "包校验通过\n  id      {}\n  version {}\n  scope   {}\n  文件    {} 个，共 {} 字节\n  签名    未校验（本版只做结构与 sha256）",
        v.lock.id,
        v.lock.version,
        v.lock.scope.as_deref().unwrap_or("app"),
        v.files.len(),
        v.total_bytes
    );
    let _ = fs::remove_dir_all(&stage);
    Ok((v, msg))
}

/// 安装到 `<data_root>/plugins/<id>/`（shared）或指定 app 目录（app scope）。
pub fn install(pkg: &Path, data_root: &Path, app_data: Option<&Path>) -> Result<String, String> {
    let stage_root = data_root
        .join("tmp")
        .join(format!("pkg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage_root);
    let v = extract_verified(pkg, &stage_root)?;
    let id = v.lock.id.clone();
    let scope = v.lock.scope.clone().unwrap_or_else(|| "shared".into());

    let dest = match scope.as_str() {
        "app" => {
            let base = app_data.ok_or("scope=app 的包需要 --app <app_id>（装到该应用私有目录）")?;
            base.join("plugins").join(&id)
        }
        _ => data_root.join("plugins").join(&id),
    };

    // 原子替换：旧的先挪走，失败了也能看出来
    let old = if dest.exists() {
        let bak = data_root
            .join("tmp")
            .join(format!("pkg-old-{}-{}", id, std::process::id()));
        let _ = fs::remove_dir_all(&bak);
        fs::rename(&dest, &bak).map_err(|e| format!("移走旧版本失败：{e}"))?;
        Some(bak)
    } else {
        None
    };
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
    }
    match fs::rename(&stage_root, &dest) {
        Ok(()) => {}
        Err(e) => {
            // 回滚旧版本，别把用户晾在"装了一半"
            if let Some(bak) = &old {
                let _ = fs::rename(bak, &dest);
            }
            return Err(format!("落位失败：{e}"));
        }
    }
    if let Some(bak) = old {
        let _ = fs::remove_dir_all(bak);
    }

    Ok(format!(
        "已安装 {} v{}（{}）\n  落位 {}\n  文件 {} 个，共 {} 字节",
        id,
        v.lock.version,
        scope,
        dest.display(),
        v.files.len(),
        v.total_bytes
    ))
}

/// 列出已安装的共享插件（`<data_root>/plugins/*`）。
pub fn list(data_root: &Path) -> Result<String, String> {
    let dir = data_root.join("plugins");
    let mut rows = Vec::new();
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            let id = e.file_name().to_string_lossy().to_string();
            if !valid_id(&id) || !e.path().is_dir() {
                continue;
            }
            let text = fs::read_to_string(e.path().join("plugin.json")).unwrap_or_default();
            let meta: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
            let v = meta.get("version").and_then(|x| x.as_str()).unwrap_or("?");
            let n = meta.get("name").and_then(|x| x.as_str()).unwrap_or("");
            rows.push(format!("  {id:<24} v{v:<10} {n}"));
        }
    }
    rows.sort();
    if rows.is_empty() {
        Ok(format!("（{} 下还没有共享插件）", dir.display()))
    } else {
        Ok(format!(
            "共享插件（{}）：\n{}",
            dir.display(),
            rows.join("\n")
        ))
    }
}

/// 移除共享插件（只删 `<data_root>/plugins/<id>/`）。
pub fn remove(data_root: &Path, id: &str) -> Result<String, String> {
    if !valid_id(id) {
        return Err(format!("id 不合法：{id}"));
    }
    let dir = data_root.join("plugins").join(id);
    if !dir.is_dir() {
        return Err(format!("没有这个共享插件：{id}"));
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("删除失败：{e}"))?;
    Ok(format!("已移除共享插件 {id}（{}）", dir.display()))
}

/// CLI 入口：`xshell plugin <verify|install|list|remove> ...`
pub fn cli(args: &[String], data_root: &Path) -> Result<String, String> {
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        return Err(usage());
    };
    match cmd {
        "verify" => {
            let p = args.get(1).ok_or(usage())?;
            verify(Path::new(p)).map(|(_, msg)| msg)
        }
        "install" => {
            let p = args.get(1).ok_or(usage())?;
            let mut app: Option<&str> = None;
            let mut i = 2;
            while i < args.len() {
                if args[i] == "--app" {
                    app = args.get(i + 1).map(|s| s.as_str());
                    i += 2;
                } else {
                    i += 1;
                }
            }
            let app_data = app.map(|id| data_root.join("apps").join(id).join("data"));
            install(Path::new(p), data_root, app_data.as_deref())
        }
        "list" => list(data_root),
        "remove" => {
            let id = args.get(1).ok_or(usage())?;
            remove(data_root, id)
        }
        _ => Err(usage()),
    }
}

fn usage() -> String {
    "用法：\n  xshell plugin verify <包.xplugin>\n  xshell plugin install <包.xplugin> [--app <app_id>]\n  xshell plugin list\n  xshell plugin remove <id>".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_path_traversal_and_bad_exts() {
        assert!(check_rel_path("main.js").is_ok());
        assert!(check_rel_path("assets/a.png").is_ok());
        assert!(check_rel_path("svc/engine.exe").is_ok());
        assert!(check_rel_path("../evil.js").is_err());
        assert!(check_rel_path("/abs/main.js").is_err());
        assert!(check_rel_path("a\\b.js").is_err());
        assert!(check_rel_path("engine.exe").is_err()); // exe 不在 svc/ 下
        assert!(check_rel_path("run.ps1").is_err());
    }

    #[test]
    fn ids_are_strict() {
        assert!(valid_id("gomusicdl"));
        assert!(!valid_id("../x"));
        assert!(!valid_id("UPPER"));
        assert!(!valid_id(""));
    }
}
