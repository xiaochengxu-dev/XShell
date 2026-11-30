//! 能力（Capability）执行层（§8 桥 / IPC 协议）。
//!
//! 本模块只负责"已通过门禁校验后的实际执行"。校验链（§7.3）在 `core` 中完成，
//! 这里接收一个已解析的 App 上下文，并用 `cap-std` 做句柄级目录隔离（§8.3）。

use std::path::Path;

use cap_std::ambient_authority;
use cap_std::fs::Dir;
use serde_json::{Value, json};

use crate::model::{BASELINE_PERMS, DirGrant, SHELL_VERSION};
use crate::paths::is_within;
use crate::util::{b64, b64_decode, normalize_rel_path};

/// 单次读写的体积上限（防滥用）。
const MAX_IO: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct CapError {
    pub code: &'static str,
    pub msg: String,
}

impl CapError {
    pub fn new(code: &'static str, msg: impl Into<String>) -> Self {
        Self {
            code,
            msg: msg.into(),
        }
    }
    fn invalid(msg: impl Into<String>) -> Self {
        Self::new("EINVAL", msg)
    }
    fn io(msg: impl Into<String>) -> Self {
        Self::new("EIO", msg)
    }
}

/// 执行一次文件/系统能力调用。
///
/// `grants` 为**本次调用**从数据库现查所得的目录授权（满足 §6.4 撤销实时生效）。
pub fn execute(
    app_id: &str,
    origin: &str,
    root: &Path,
    grants: &[DirGrant],
    granted_perms: &[String],
    cap: &str,
    args: &Value,
) -> Result<Value, CapError> {
    match cap {
        "sys.info" => Ok(json!({
            "shell_version": SHELL_VERSION,
            "app_id": app_id,
            "origin": origin,
            "granted_perms": granted_perms,
            "baseline_perms": BASELINE_PERMS,
            "dirs": grants.iter().map(|g| json!({
                "grant_id": g.grant_id,
                "label": g.label,
                "mode": g.mode,
                "source": g.source,
            })).collect::<Vec<_>>(),
        })),

        "fs.dirs" => Ok(json!(
            grants
                .iter()
                .map(|g| json!({
                    "grant_id": g.grant_id,
                    "label": g.label,
                    "mode": g.mode,
                    "source": g.source,
                }))
                .collect::<Vec<_>>()
        )),

        "fs.list" => {
            let (dir, rel) = lookup(grants, root, args)?;
            // 空 rel 表示授权目录根；Windows 下 `read_dir("")` 非法，需显式用 "."。
            let read_path = if rel.is_empty() { "." } else { rel.as_str() };
            let rd = dir
                .read_dir(read_path)
                .map_err(|e| CapError::io(format!("读取目录失败: {e}")))?;
            let mut items = Vec::new();
            for ent in rd {
                let ent = ent.map_err(|e| CapError::io(e.to_string()))?;
                let name = ent.file_name().to_string_lossy().to_string();
                let child = if rel.is_empty() {
                    name.clone()
                } else {
                    format!("{rel}/{name}")
                };
                let (is_dir, size) = match dir.metadata(&child) {
                    Ok(m) => (m.is_dir(), m.len()),
                    Err(_) => (false, 0),
                };
                items.push(json!({ "name": name, "is_dir": is_dir, "size": size }));
            }
            items.sort_by(|a, b| {
                let ad = a["is_dir"].as_bool().unwrap_or(false);
                let bd = b["is_dir"].as_bool().unwrap_or(false);
                bd.cmp(&ad).then_with(|| {
                    a["name"]
                        .as_str()
                        .unwrap_or("")
                        .cmp(b["name"].as_str().unwrap_or(""))
                })
            });
            Ok(json!({ "items": items }))
        }

        "fs.read" => {
            let (dir, rel) = lookup(grants, root, args)?;
            let meta = dir
                .metadata(&rel)
                .map_err(|e| map_not_found(e, "文件不存在"))?;
            if meta.is_dir() {
                return Err(CapError::invalid("目标是目录，不能读取为文件"));
            }
            if meta.len() as usize > MAX_IO {
                return Err(CapError::new("ETOOLARGE", "文件超过 32MB 上限"));
            }
            let bytes = dir.read(&rel).map_err(|e| CapError::io(e.to_string()))?;
            let encoding = args
                .get("encoding")
                .and_then(|v| v.as_str())
                .unwrap_or("utf8");
            if encoding == "base64" {
                Ok(json!({ "encoding": "base64", "data": b64(&bytes), "size": bytes.len() }))
            } else {
                let s = String::from_utf8(bytes)
                    .map_err(|_| CapError::invalid("文件不是合法 UTF-8，请使用 encoding=base64"))?;
                Ok(json!({ "encoding": "utf8", "data": s, "size": s.len() }))
            }
        }

        "fs.write" => {
            let (dir, rel) = lookup(grants, root, args)?;
            require_rw(args, grants)?;
            let encoding = args
                .get("encoding")
                .and_then(|v| v.as_str())
                .unwrap_or("utf8");
            let data = args
                .get("data")
                .and_then(|v| v.as_str())
                .ok_or_else(|| CapError::invalid("缺少 data"))?;
            let bytes = match encoding {
                "base64" => b64_decode(data).map_err(CapError::invalid)?,
                _ => data.as_bytes().to_vec(),
            };
            if bytes.len() > MAX_IO {
                return Err(CapError::new("ETOOLARGE", "写入超过 32MB 上限"));
            }
            // 自动补齐父目录，降低调用方摩擦。
            if let Some((parent, _)) = rel.rsplit_once('/') {
                if !parent.is_empty() {
                    let _ = dir.create_dir_all(parent);
                }
            }
            dir.write(&rel, &bytes)
                .map_err(|e| CapError::io(format!("写入失败: {e}")))?;
            Ok(json!({ "size": bytes.len() }))
        }

        "fs.mkdir" => {
            let (dir, rel) = lookup(grants, root, args)?;
            require_rw(args, grants)?;
            dir.create_dir_all(&rel)
                .map_err(|e| CapError::io(format!("创建目录失败: {e}")))?;
            Ok(json!({ "ok": true }))
        }

        "fs.remove" => {
            let (dir, rel) = lookup(grants, root, args)?;
            require_rw(args, grants)?;
            let recursive = args
                .get("recursive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let meta = dir
                .metadata(&rel)
                .map_err(|e| map_not_found(e, "目标不存在"))?;
            if meta.is_dir() {
                let r = if recursive {
                    dir.remove_dir_all(&rel)
                } else {
                    dir.remove_dir(&rel)
                };
                r.map_err(|e| CapError::io(format!("删除目录失败: {e}")))?;
            } else {
                dir.remove_file(&rel)
                    .map_err(|e| CapError::io(format!("删除文件失败: {e}")))?;
            }
            Ok(json!({ "ok": true }))
        }

        "fs.stat" => {
            let (dir, rel) = lookup(grants, root, args)?;
            match dir.metadata(&rel) {
                Ok(m) => {
                    let modified_ms = m
                        .modified()
                        .ok()
                        .and_then(|t| {
                            t.duration_since(cap_std::time::SystemClock::UNIX_EPOCH)
                                .ok()
                        })
                        .map(|d| d.as_millis() as i64);
                    Ok(json!({
                        "exists": true,
                        "is_dir": m.is_dir(),
                        "size": m.len(),
                        "modified_ms": modified_ms,
                    }))
                }
                Err(_) => Ok(json!({ "exists": false })),
            }
        }

        _ => Err(CapError::new("EUNSUPPORTED", format!("未知能力: {cap}"))),
    }
}

fn map_not_found(e: std::io::Error, msg: &str) -> CapError {
    if e.kind() == std::io::ErrorKind::NotFound {
        CapError::new("ENOENT", msg)
    } else {
        CapError::io(e.to_string())
    }
}

/// 依据 `args.dir`（grant_id）与 `args.rel` 解析出受限于该授权的目录句柄与归一化相对路径。
fn lookup(grants: &[DirGrant], root: &Path, args: &Value) -> Result<(Dir, String), CapError> {
    let grant_id = args
        .get("dir")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CapError::invalid("缺少 dir（目录授权的 grant_id）"))?;
    let grant = grants
        .iter()
        .find(|g| g.grant_id == grant_id)
        .ok_or_else(|| CapError::new("EPERM", format!("未授权目录: {grant_id}")))?;

    let rel = match args.get("rel").and_then(|v| v.as_str()) {
        Some(r) => normalize_rel_path(r).map_err(CapError::invalid)?,
        None => String::new(),
    };

    // 所有授权路径都收敛在 Data Root 内 → 越界即无效（§5.2）。
    let abs = root.join(&grant.rel_path);
    if !is_within(root, &abs) {
        return Err(CapError::new("EPERM", "授权路径越出 Data Root"));
    }
    let dir = Dir::open_ambient_dir(&abs, ambient_authority())
        .map_err(|e| CapError::io(format!("打开授权目录失败: {e}")))?;
    Ok((dir, rel))
}

fn require_rw(args: &Value, grants: &[DirGrant]) -> Result<(), CapError> {
    let grant_id = args.get("dir").and_then(|v| v.as_str()).unwrap_or("");
    let grant = grants
        .iter()
        .find(|g| g.grant_id == grant_id)
        .ok_or_else(|| CapError::new("EPERM", "未授权目录"))?;
    if grant.mode != "rw" {
        return Err(CapError::new("EROFS", "该目录为只读授权"));
    }
    Ok(())
}
