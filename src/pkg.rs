//! `.xplugin` 包：固定结构 + 文件清单 sha256 + Ed25519 签名 + 原子落位。
//!
//! 只做五件事：**校验**（结构/白名单/哈希/签名）、**落位**（原子替换 + 保留上一版）、
//! **列出**、**回滚**、**移除**。
//!
//! 包结构（严格）：
//! ```text
//! foo-1.2.0.xplugin
//! ├─ plugin.lock.json   元数据 + 每文件 sha256 + keyId（签名对象）
//! ├─ plugin.json
//! ├─ main.js
//! ├─ svc/<name>.exe     可选：随包携带的本机服务（只许在 svc/ 下）
//! └─ SIGNATURE          可选：锁文件的 detached Ed25519 签名（base64）
//! ```

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::sign;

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
    /// 签名者 keyId（`plugin sign` 写入）。
    #[serde(default, rename = "keyId")]
    pub key_id: Option<String>,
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

pub struct Verified {
    pub lock: Lock,
    pub total_bytes: u64,
    pub files: Vec<(String, PathBuf, String)>,
    /// 验签通过的发布者 keyId；`None` = 未签名（仅 `--dev` 且 app scope）。
    pub signed_key: Option<String>,
    pub lock_bytes: Vec<u8>,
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

/// 包内相对路径的硬规则：相对、无 `..`、后缀白名单、exe 只在 svc/。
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
            Component::Normal(_) | Component::CurDir => {}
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

pub fn valid_id(id: &str) -> bool {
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

/// 解压 + 逐文件校验 + 验签到 `stage`；成功返回清单。
fn extract_verified(
    pkg: &Path,
    stage: &Path,
    data_root: &Path,
    dev: bool,
) -> Result<Verified, String> {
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

    let mut lock_bytes: Option<Vec<u8>> = None;
    let mut sig_b64: Option<String> = None;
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
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)
            .map_err(|e| format!("读 {name} 失败：{e}"))?;
        match name.as_str() {
            "plugin.lock.json" => lock_bytes = Some(buf),
            "SIGNATURE" => {
                sig_b64 = Some(String::from_utf8(buf).map_err(|_| "SIGNATURE 不是文本")?);
            }
            _ => entries.push(name),
        }
    }

    let lock_bytes = lock_bytes.ok_or("缺 plugin.lock.json（包必须带清单）")?;
    let lock: Lock =
        serde_json::from_slice(&lock_bytes).map_err(|e| format!("lock 解析失败：{e}"))?;

    if lock.format != 1 {
        return Err(format!("不支持的包格式版本 {}（本版只认 1）", lock.format));
    }
    if !valid_id(&lock.id) {
        return Err(format!("id 不合法：{}", lock.id));
    }
    let scope = lock.scope.clone().unwrap_or_else(|| "app".into());
    if scope != "app" && scope != "shared" {
        return Err(format!("scope 只能是 app / shared：{scope}"));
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

    // 签名：有就必须验过；没有就要 --dev，且不能是 shared
    let signed_key = match &sig_b64 {
        Some(sig) => {
            let key_id = lock
                .key_id
                .clone()
                .ok_or("包里有 SIGNATURE，但 lock 没有 keyId")?;
            sign::verify_signature(
                &lock_bytes,
                sig.trim(),
                &key_id,
                data_root,
                Some(scope.as_str()),
            )?;
            Some(key_id)
        }
        None => {
            if !dev {
                return Err(
                    "包未签名：先 xshell plugin sign 签名，或加 --dev 只装本机自测包".into(),
                );
            }
            if scope == "shared" {
                return Err("未签名的包不能装成 shared：共享插件必须签名".into());
            }
            None
        }
    };

    // 撤销：被撤销的包（按 id/version）一律拒绝
    if sign::is_package_revoked(data_root, &lock.id, &lock.version)? {
        return Err(format!(
            "包 {} v{} 已被撤销（trust 撤销清单）",
            lock.id, lock.version
        ));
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
        signed_key,
        lock_bytes,
    })
}

fn summary(v: &Verified) -> String {
    format!(
        "  id      {}\n  version {}\n  scope   {}\n  文件    {} 个，共 {} 字节\n  签名    {}",
        v.lock.id,
        v.lock.version,
        v.lock.scope.as_deref().unwrap_or("app"),
        v.files.len(),
        v.total_bytes,
        match &v.signed_key {
            Some(k) => format!("已验签（发布者 {k}）"),
            None => "未签名（--dev 本机自测）".to_string(),
        }
    )
}

/// 校验（不落位）。
pub fn verify(pkg: &Path, data_root: &Path) -> Result<String, String> {
    let stage = std::env::temp_dir().join(format!("xshell-pkg-verify-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    let v = extract_verified(pkg, &stage, data_root, false);
    let _ = fs::remove_dir_all(&stage);
    let v = v?;
    Ok(format!("包校验通过\n{}", summary(&v)))
}

/// 安装：`shared` → `<data_root>/plugins/<id>/`；`app` → 该应用私有目录。
/// 旧版本挪到 `<data_root>/plugins/.prev/<id>/`，可用 `plugin rollback` 回退。
pub fn install(
    pkg: &Path,
    data_root: &Path,
    app_data: Option<&Path>,
    dev: bool,
    allow_downgrade: bool,
) -> Result<String, String> {
    let stage_root = data_root
        .join("tmp")
        .join(format!("pkg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage_root);
    let v = extract_verified(pkg, &stage_root, data_root, dev)?;
    let id = v.lock.id.clone();
    let scope = v.lock.scope.clone().unwrap_or_else(|| "app".into());

    let dest = match scope.as_str() {
        "app" => {
            let base = app_data.ok_or("scope=app 的包需要 --app <app_id>（装到该应用私有目录）")?;
            base.join("plugins").join(&id)
        }
        _ => data_root.join("plugins").join(&id),
    };

    // 降级保护：默认不允许把已装的新版本换回旧版本
    if dest.is_dir() && !allow_downgrade {
        let old_text = fs::read_to_string(dest.join("plugin.json")).unwrap_or_default();
        let old_ver = serde_json::from_str::<serde_json::Value>(&old_text)
            .ok()
            .and_then(|m| m.get("version").and_then(|x| x.as_str()).map(String::from))
            .unwrap_or_default();
        if !old_ver.is_empty() && !crate::manifest::version_ge(&v.lock.version, &old_ver) {
            return Err(format!(
                "已装的是 v{old_ver}，这个包是 v{}（更旧）。要降级请加 --allow-downgrade",
                v.lock.version
            ));
        }
    }

    // 持久化安装记录：给备份/恢复提示用，不参与包签名校验。
    // 写进 stage 后再 rename，避免“插件已装但记录丢失”的半状态。
    let signed = v.signed_key.is_some();
    let record = serde_json::json!({
        "id": id,
        "version": v.lock.version,
        "scope": scope,
        "keyId": v.signed_key,
        "signed": signed,
        "dev": dev,
        "source": if dev { "dev" } else { "package" },
        "installedAt": crate::util::now_ms(),
    });
    let record_text =
        serde_json::to_vec_pretty(&record).map_err(|e| format!("序列化安装记录失败：{e}"))?;
    fs::write(stage_root.join(".xshell-install.json"), record_text)
        .map_err(|e| format!("写入安装记录失败：{e}"))?;
    if dest.exists() {
        let prev = data_root.join("plugins").join(".prev").join(&id);
        if let Some(p) = prev.parent() {
            fs::create_dir_all(p).map_err(|e| format!("建备份目录失败：{e}"))?;
        }
        let _ = fs::remove_dir_all(&prev);
        fs::rename(&dest, &prev).map_err(|e| format!("保留旧版本失败：{e}"))?;
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
    }
    if let Err(e) = fs::rename(&stage_root, &dest) {
        // 回滚旧版本，别把用户晾在"装了一半"
        let prev = data_root.join("plugins").join(".prev").join(&id);
        if prev.exists() {
            let _ = fs::rename(&prev, &dest);
        }
        return Err(format!("落位失败：{e}"));
    }

    Ok(format!(
        "已安装 {} v{}（{}）\n  落位 {}\n{}\n  （上一版保留在 plugins/.prev/{}，可 plugin rollback）",
        id,
        v.lock.version,
        scope,
        dest.display(),
        summary(&v),
        id
    ))
}

/// 回滚到上一版（上一版来自最近一次 install 的备份）。
pub fn rollback(data_root: &Path, id: &str) -> Result<String, String> {
    if !valid_id(id) {
        return Err(format!("id 不合法：{id}"));
    }
    let dest = data_root.join("plugins").join(id);
    let prev = data_root.join("plugins").join(".prev").join(id);
    if !prev.is_dir() {
        return Err(format!("没有可回滚的上一版：{}", prev.display()));
    }
    let trashed = data_root
        .join("tmp")
        .join(format!("rollback-{}-{}", id, std::process::id()));
    let _ = fs::remove_dir_all(&trashed);
    if dest.exists() {
        fs::rename(&dest, &trashed).map_err(|e| format!("移走当前版本失败：{e}"))?;
    }
    match fs::rename(&prev, &dest) {
        Ok(()) => {
            let _ = fs::remove_dir_all(&trashed);
            Ok(format!("已回滚 {id}（当前版本已丢弃）"))
        }
        Err(e) => {
            if trashed.exists() {
                let _ = fs::rename(&trashed, &dest);
            }
            Err(format!("回滚失败：{e}"))
        }
    }
}

/// 列出已安装的共享插件。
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

/// 把 `url`（https）下载到 `dest`，带体积上限与超时。供 `pkg.install` 用。
pub fn fetch_to(url: &str, dest: &Path) -> Result<(), String> {
    let u = url::Url::parse(url).map_err(|e| format!("URL 非法：{e}"))?;
    if u.scheme() != "https" {
        return Err("只接受 https 的包地址".into());
    }
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(std::time::Duration::from_secs(180)))
            .user_agent(concat!("XShell/", env!("CARGO_PKG_VERSION")))
            .build(),
    );
    let res = agent
        .get(url)
        .call()
        .map_err(|e| format!("下载失败：{e}"))?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
    }
    let mut out = fs::File::create(dest).map_err(|e| format!("写临时文件失败：{e}"))?;
    let mut reader = res.into_body().into_reader();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("读响应失败：{e}"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_PKG_BYTES {
            let _ = fs::remove_file(dest);
            return Err(format!("包超过 {} MiB 上限", MAX_PKG_BYTES / 1024 / 1024));
        }
        std::io::Write::write_all(&mut out, &buf[..n]).map_err(|e| format!("写文件失败：{e}"))?;
    }
    Ok(())
}

/// 取一个 https 响应体（带上限；catalog 用）。
pub fn fetch_bytes(url: &str, max: u64) -> Result<Vec<u8>, String> {
    let u = url::Url::parse(url).map_err(|e| format!("URL 非法：{e}"))?;
    if u.scheme() != "https" {
        return Err("只接受 https".into());
    }
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(std::time::Duration::from_secs(30)))
            .user_agent(concat!("XShell/", env!("CARGO_PKG_VERSION")))
            .build(),
    );
    let res = agent
        .get(url)
        .call()
        .map_err(|e| format!("请求失败：{e}"))?;
    let mut reader = res.into_body().into_reader();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let n = reader
            .read(&mut chunk)
            .map_err(|e| format!("读响应失败：{e}"))?;
        if n == 0 {
            break;
        }
        if buf.len() as u64 + n as u64 > max {
            return Err(format!("响应超过 {max} 字节上限"));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(buf)
}

/// 把插件目录打成 `.xplugin`（未签名；随后用 `plugin sign` 签）。
/// 生成的 `plugin.lock.json` 就是唯一真相：逐文件 sha256 + size。
pub fn pack(
    src: &Path,
    out_dir: &Path,
    scope: Option<&str>,
    version: Option<&str>,
    with_exe: Option<&Path>,
    service_artifact: Option<&str>,
) -> Result<String, String> {
    let meta_text = fs::read_to_string(src.join("plugin.json"))
        .map_err(|e| format!("读不到 plugin.json：{e}"))?;
    let meta: serde_json::Value =
        serde_json::from_str(&meta_text).map_err(|e| format!("plugin.json 不是合法 JSON：{e}"))?;
    let id = meta
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or("plugin.json 缺 id")?
        .to_string();
    if !valid_id(&id) {
        return Err(format!("id 不合法：{id}"));
    }
    let ver = version
        .map(|s| s.to_string())
        .or_else(|| {
            meta.get("version")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .ok_or("plugin.json 缺 version（或用 --version 指定）")?;
    let api = meta.get("api").and_then(|v| v.as_u64()).unwrap_or(1);
    if api != 1 {
        return Err(format!("api 必须是 1（当前 {api}）"));
    }
    let scope_s = scope.unwrap_or("app").to_string();
    if scope_s != "app" && scope_s != "shared" {
        return Err(format!("scope 只能是 app / shared：{scope_s}"));
    }

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) -> Result<(), String> {
        for e in fs::read_dir(dir).map_err(|e| format!("读目录失败：{e}"))? {
            let e = e.map_err(|e| e.to_string())?;
            let p = e.path();
            if p.is_dir() {
                walk(root, &p, out)?;
                continue;
            }
            let rel = p
                .strip_prefix(root)
                .map_err(|_| "路径解析失败".to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            check_rel_path(&rel)?;
            let data = fs::read(&p).map_err(|e| format!("读 {rel} 失败：{e}"))?;
            out.push((rel, data));
        }
        Ok(())
    }
    walk(src, src, &mut files)?;
    if files.len() > MAX_FILES {
        return Err(format!("文件数超过上限 {}", MAX_FILES));
    }
    // 随包程序：把引擎拷进包内，并把 service.artifact 写进 plugin.json（只改包内副本）
    if let Some(exe) = with_exe {
        let art = service_artifact
            .unwrap_or("svc/engine.exe")
            .replace('\\', "/");
        check_rel_path(&art)?;
        if !art.starts_with("svc/") || !art.ends_with(".exe") {
            return Err("--service-artifact 必须是 svc/<name>.exe".into());
        }
        let exe_bytes = fs::read(exe).map_err(|e| format!("读引擎程序失败：{e}"))?;
        let meta_idx = files
            .iter()
            .position(|f| f.0 == "plugin.json")
            .ok_or("缺 plugin.json")?;
        let mut meta: serde_json::Value = serde_json::from_slice(&files[meta_idx].1)
            .map_err(|e| format!("plugin.json 不是合法 JSON：{e}"))?;
        let svc = meta
            .get_mut("service")
            .ok_or("plugin.json 里没有 service 块：这个插件不带本机程序")?
            .as_object_mut()
            .ok_or("service 必须是对象")?;
        svc.insert("artifact".into(), serde_json::Value::String(art.clone()));
        files[meta_idx].1 =
            (serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())? + "\n").into_bytes();
        files.retain(|f| f.0 != art);
        files.push((art.clone(), exe_bytes));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
    if !names.contains(&"plugin.json") || !names.contains(&"main.js") {
        return Err("插件目录必须包含 plugin.json 与 main.js".into());
    }

    let lock = serde_json::json!({
        "format": 1,
        "id": id,
        "version": ver,
        "scope": scope_s,
        "api": 1,
        "files": files.iter().map(|(rel, data)| serde_json::json!({
            "path": rel,
            "sha256": sha256_hex(data),
            "size": data.len(),
        })).collect::<Vec<_>>(),
    });
    let lock_text = serde_json::to_string_pretty(&lock).map_err(|e| e.to_string())? + "\n";

    fs::create_dir_all(out_dir).map_err(|e| format!("建输出目录失败：{e}"))?;
    let out = out_dir.join(format!(
        "{id}-{}.xplugin",
        lock["version"].as_str().unwrap_or("0")
    ));
    let f = fs::File::create(&out).map_err(|e| format!("建包失败：{e}"))?;
    let mut zw = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zw.start_file("plugin.lock.json", opts)
        .map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut zw, lock_text.as_bytes()).map_err(|e| e.to_string())?;
    for (rel, data) in &files {
        zw.start_file(rel.as_str(), opts)
            .map_err(|e| e.to_string())?;
        std::io::Write::write_all(&mut zw, data).map_err(|e| e.to_string())?;
    }
    zw.finish().map_err(|e| format!("收尾失败：{e}"))?;

    Ok(format!(
        "已打包：{}\n  id      {id}\n  version {}\n  scope   {scope_s}\n  文件    {} 个，共 {} 字节\n\n下一步：\n  xshell plugin sign \"{}\" --key <私钥.json>\n  xshell plugin verify \"{}\"",
        out.display(),
        lock["version"].as_str().unwrap_or("?"),
        files.len(),
        files.iter().map(|f| f.1.len()).sum::<usize>(),
        out.display(),
        out.display()
    ))
}

/// CLI 入口：`xshell plugin <子命令> ...`
pub fn cli(args: &[String], data_root: &Path) -> Result<String, String> {
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        return Err(usage());
    };
    match cmd {
        "pack" => {
            let src = Path::new(args.get(1).ok_or_else(usage)?);
            let out = flag_value(&args[2..], "--out").unwrap_or_else(|| "dist".to_string());
            let scope = flag_value(&args[2..], "--scope");
            let version = flag_value(&args[2..], "--version");
            let with_exe = flag_value(&args[2..], "--with-exe");
            let art = flag_value(&args[2..], "--service-artifact");
            pack(
                src,
                Path::new(&out),
                scope.as_deref(),
                version.as_deref(),
                with_exe.as_deref().map(Path::new),
                art.as_deref(),
            )
        }
        "verify" => {
            let p = args.get(1).ok_or_else(usage)?;
            verify(Path::new(p), data_root)
        }
        "install" => {
            let p = args.get(1).ok_or_else(usage)?;
            let (app, dev, allow_downgrade) = parse_install_flags(&args[2..]);
            let app_data = app.map(|id| data_root.join("apps").join(id).join("data"));
            install(
                Path::new(p),
                data_root,
                app_data.as_deref(),
                dev,
                allow_downgrade,
            )
        }
        "list" => list(data_root),
        "remove" => remove(data_root, args.get(1).ok_or_else(usage)?),
        "rollback" => rollback(data_root, args.get(1).ok_or_else(usage)?),
        "keygen" => {
            let (out, id) = parse_keygen_flags(&args[1..]);
            sign::keygen(Path::new(&out), &id)
        }
        "sign" => {
            let p = args.get(1).ok_or_else(usage)?;
            let key = flag_value(&args[2..], "--key").ok_or("sign 需要 --key <私钥.json>")?;
            sign::sign_package(Path::new(p), Path::new(&key))
        }
        "sign-catalog" => {
            let p = args.get(1).ok_or_else(usage)?;
            let key =
                flag_value(&args[2..], "--key").ok_or("sign-catalog 需要 --key <私钥.json>")?;
            sign::sign_catalog_file(Path::new(p), Path::new(&key))
        }
        "verify-catalog" => {
            let p = Path::new(args.get(1).ok_or_else(usage)?);
            let bytes = fs::read(p).map_err(|e| format!("读目录失败：{e}"))?;
            let sig_path = p.with_extension("json.sig");
            let sig =
                fs::read_to_string(&sig_path).map_err(|e| format!("读签名失败：{e}"))?;
            let key = sign::verify_catalog(&bytes, &sig, data_root)?;
            Ok(format!("目录验签通过（发布者 {key}）"))
        }
        "trust" => match args.get(1).map(|s| s.as_str()) {
            Some("import") => {
                let p = args.get(2).ok_or("trust import 需要公钥文件")?;
                sign::trust_import(data_root, Path::new(p), parse_scopes(&args[3..]).as_deref())
            }
            Some("list") => sign::trust_list(data_root),
            Some("remove") => sign::trust_remove(data_root, args.get(2).ok_or("缺 keyId")?),
            Some("revoke") => sign::revoke(data_root, args.get(2).ok_or("缺 keyId")?),
            Some("unrevoke") => sign::unrevoke(data_root, args.get(2).ok_or("缺 keyId")?),
            Some("revoke-pkg") => sign::revoke_package(
                data_root,
                args.get(2).ok_or("缺插件 id")?,
                args.get(3).map(|s| s.as_str()),
            ),
            Some("revocations") => sign::list_revocations(data_root),
            _ => Err("用法：xshell plugin trust import <pub.json> | list | remove <keyId> | revoke <keyId> | unrevoke <keyId> | revoke-pkg <id> [version] | revocations".into()),
        },
        _ => Err(usage()),
    }
}

fn parse_scopes(args: &[String]) -> Option<Vec<String>> {
    let v = flag_value(args, "--scope")?;
    let out: Vec<String> = v
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if out.is_empty() { None } else { Some(out) }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            return args.get(i + 1).cloned();
        }
        i += 1;
    }
    None
}

fn parse_install_flags(args: &[String]) -> (Option<&str>, bool, bool) {
    let mut app = None;
    let mut dev = false;
    let mut allow_downgrade = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--app" => {
                app = args.get(i + 1).map(|s| s.as_str());
                i += 2;
            }
            "--dev" => {
                dev = true;
                i += 1;
            }
            "--allow-downgrade" => {
                allow_downgrade = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    (app, dev, allow_downgrade)
}

fn parse_keygen_flags(args: &[String]) -> (String, String) {
    let out = flag_value(args, "--out").unwrap_or_else(|| ".".to_string());
    let id = flag_value(args, "--id").unwrap_or_else(|| "local".to_string());
    (out, id)
}

fn usage() -> String {
    "用法：\n  xshell plugin verify <包.xplugin>\n  xshell plugin install <包.xplugin> [--app <app_id>] [--dev] [--allow-downgrade]\n  xshell plugin list\n  xshell plugin remove <id>\n  xshell plugin rollback <id>\n  xshell plugin keygen [--id <keyId>] [--out <目录>]\n  xshell plugin sign <包.xplugin> --key <私钥.json>\n  xshell plugin sign-catalog <catalog.json> --key <私钥.json>\n  xshell plugin verify-catalog <catalog.json>\n  xshell plugin trust import <公钥.json> | list | remove <keyId> | revoke <keyId> | unrevoke <keyId> | revoke-pkg <id> [version] | revocations".into()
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
        assert!(check_rel_path("engine.exe").is_err());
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
