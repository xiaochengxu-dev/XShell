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

/// 单次读写的体积上限（防滥用，§8.4.1）。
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

/// 一次调用的落点：已打开的授权根目录句柄 + 归一化后的相对路径。
struct Target {
    dir: Dir,
    rel: String,
    grant: DirGrant,
}

impl Target {
    /// 取用于文件系统操作的路径；授权根本身以 `"."` 表示。
    fn path(&self) -> &str {
        if self.rel.is_empty() { "." } else { &self.rel }
    }

    fn require_path(&self) -> Result<&str, CapError> {
        if self.rel.is_empty() {
            return Err(CapError::invalid("缺少 rel（该能力不允许作用于授权根）"));
        }
        Ok(&self.rel)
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
            let t = resolve(grants, root, args)?;
            let rd = t
                .dir
                .read_dir(t.path())
                .map_err(|e| map_open_error(e, "读取目录失败"))?;
            let mut items = Vec::new();
            for ent in rd {
                let ent = ent.map_err(|e| CapError::io(e.to_string()))?;
                let name = ent.file_name().to_string_lossy().to_string();
                let child = if t.rel.is_empty() {
                    name.clone()
                } else {
                    format!("{}/{}", t.rel, name)
                };
                let (is_dir, size) = match t.dir.metadata(&child) {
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
            let t = resolve(grants, root, args)?;
            let path = t.require_path()?;
            let encoding = read_encoding(args)?;
            let meta = t
                .dir
                .metadata(path)
                .map_err(|e| map_not_found(e, "文件不存在"))?;
            if meta.is_dir() {
                return Err(CapError::invalid("目标是目录，不能读取为文件"));
            }
            if meta.len() as usize > MAX_IO {
                return Err(CapError::new("ETOOLARGE", "文件超过 32MB 上限"));
            }
            let bytes = t.dir.read(path).map_err(|e| CapError::io(e.to_string()))?;
            if encoding == "base64" {
                Ok(json!({ "encoding": "base64", "data": b64(&bytes), "size": bytes.len() }))
            } else {
                let s = String::from_utf8(bytes)
                    .map_err(|_| CapError::invalid("文件不是合法 UTF-8，请使用 encoding=base64"))?;
                Ok(json!({ "encoding": "utf8", "data": s, "size": s.len() }))
            }
        }

        "fs.write" => {
            let t = resolve(grants, root, args)?;
            let path = t.require_path()?.to_string();
            require_rw(&t.grant)?;
            let encoding = read_encoding(args)?;
            let data = args
                .get("data")
                .and_then(|v| v.as_str())
                .ok_or_else(|| CapError::invalid("缺少 data"))?;
            let bytes = match encoding.as_str() {
                "base64" => b64_decode(data).map_err(CapError::invalid)?,
                _ => data.as_bytes().to_vec(),
            };
            if bytes.len() > MAX_IO {
                return Err(CapError::new("ETOOLARGE", "写入超过 32MB 上限"));
            }
            // 自动补齐父目录，降低调用方摩擦。
            if let Some((parent, _)) = path.rsplit_once('/') {
                if !parent.is_empty() {
                    let _ = t.dir.create_dir_all(parent);
                }
            }
            t.dir
                .write(&path, &bytes)
                .map_err(|e| CapError::io(format!("写入失败: {e}")))?;
            Ok(json!({ "size": bytes.len() }))
        }

        "fs.mkdir" => {
            let t = resolve(grants, root, args)?;
            let path = t.require_path()?.to_string();
            require_rw(&t.grant)?;
            t.dir
                .create_dir_all(&path)
                .map_err(|e| CapError::io(format!("创建目录失败: {e}")))?;
            Ok(json!({ "ok": true }))
        }

        "fs.remove" => {
            let t = resolve(grants, root, args)?;
            let path = t.require_path()?.to_string();
            require_rw(&t.grant)?;
            let recursive = args
                .get("recursive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let meta = t
                .dir
                .metadata(&path)
                .map_err(|e| map_not_found(e, "目标不存在"))?;
            if meta.is_dir() {
                let r = if recursive {
                    t.dir.remove_dir_all(&path)
                } else {
                    t.dir.remove_dir(&path)
                };
                r.map_err(|e| CapError::io(format!("删除目录失败: {e}")))?;
            } else {
                t.dir
                    .remove_file(&path)
                    .map_err(|e| CapError::io(format!("删除文件失败: {e}")))?;
            }
            Ok(json!({ "ok": true }))
        }

        "fs.stat" => {
            let t = resolve(grants, root, args)?;
            match t.dir.metadata(t.path()) {
                Ok(m) => {
                    let modified_ms = m.modified().ok().and_then(|time| {
                        time.duration_since(cap_std::time::SystemClock::UNIX_EPOCH)
                            .ok()
                            .map(|d| d.as_millis() as i64)
                    });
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

/// 解析 `encoding` 参数：仅允许 `utf8`（默认）与 `base64`。
fn read_encoding(args: &Value) -> Result<String, CapError> {
    match args.get("encoding").and_then(|v| v.as_str()) {
        None => Ok("utf8".into()),
        Some("utf8") => Ok("utf8".into()),
        Some("base64") => Ok("base64".into()),
        Some(other) => Err(CapError::invalid(format!(
            "不支持的 encoding: {other}（仅 utf8 / base64）"
        ))),
    }
}

fn map_not_found(e: std::io::Error, msg: &str) -> CapError {
    if e.kind() == std::io::ErrorKind::NotFound {
        CapError::new("ENOENT", msg)
    } else {
        CapError::io(e.to_string())
    }
}

fn map_open_error(e: std::io::Error, msg: &str) -> CapError {
    if e.kind() == std::io::ErrorKind::NotFound {
        CapError::new("ENOENT", format!("{msg}：目录不存在"))
    } else {
        CapError::io(format!("{msg}: {e}"))
    }
}

/// 依据 `args.dir`（grant_id）与 `args.rel` 解析出受限于该授权的目录句柄与归一化相对路径。
fn resolve(grants: &[DirGrant], root: &Path, args: &Value) -> Result<Target, CapError> {
    let grant_id = args
        .get("dir")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CapError::invalid("缺少 dir（目录授权的 grant_id）"))?;
    let grant = grants
        .iter()
        .find(|g| g.grant_id == grant_id)
        .ok_or_else(|| CapError::new("EPERM", format!("未授权目录: {grant_id}")))?
        .clone();

    let rel = match args.get("rel").and_then(|v| v.as_str()) {
        Some(r) => normalize_rel_path(r).map_err(CapError::invalid)?,
        None => String::new(),
    };

    // 所有授权路径都收敛在 Data Root 内 → 越界即无效（§5.2）。
    let abs = root.join(&grant.rel_path);
    if !is_within(root, &abs) {
        return Err(CapError::new("EPERM", "授权路径越出 Data Root"));
    }
    let dir = Dir::open_ambient_dir(&abs, ambient_authority()).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            CapError::new("ENOENT", format!("授权目录不存在: {}", grant.rel_path))
        } else {
            CapError::io(format!("打开授权目录失败: {e}"))
        }
    })?;
    Ok(Target { dir, rel, grant })
}

fn require_rw(grant: &DirGrant) -> Result<(), CapError> {
    if grant.mode != "rw" {
        return Err(CapError::new("EROFS", "该目录为只读授权"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DirGrant;

    const APP: &str = "app-test";
    const ORIGIN: &str = "https://example.com";

    struct Fixture {
        root: std::path::PathBuf,
        grants: Vec<DirGrant>,
        granted: Vec<String>,
    }

    impl Fixture {
        fn new(own_mode: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("xshell-cap-{}", crate::util::new_token()));
            let own_rel = format!("apps/{APP}/data");
            std::fs::create_dir_all(root.join(&own_rel)).unwrap();
            std::fs::create_dir_all(root.join("shared/demo")).unwrap();
            let own = DirGrant {
                grant_id: "g-own".into(),
                app_id: APP.into(),
                label: APP.into(),
                rel_path: own_rel,
                mode: own_mode.into(),
                source: "own".into(),
            };
            let shared = DirGrant {
                grant_id: "g-shared".into(),
                app_id: APP.into(),
                label: "demo".into(),
                rel_path: "shared/demo".into(),
                mode: "rw".into(),
                source: "request".into(),
            };
            Self {
                root,
                grants: vec![own, shared],
                granted: vec!["fs.own".into()],
            }
        }

        fn call(&self, cap: &str, args: Value) -> Result<Value, CapError> {
            execute(
                APP,
                ORIGIN,
                &self.root,
                &self.grants,
                &self.granted,
                cap,
                &args,
            )
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn expect_code<T>(r: Result<T, CapError>, code: &str) {
        match r {
            Ok(_) => panic!("期望被拒绝（{code}），但调用成功"),
            Err(e) => assert_eq!(e.code, code, "错误码不符: {e:?}"),
        }
    }

    #[test]
    fn write_read_roundtrip_utf8() {
        let f = Fixture::new("rw");
        let w = f
            .call(
                "fs.write",
                json!({ "dir": "g-own", "rel": "notes/hi.txt", "data": "你好 XShell" }),
            )
            .unwrap();
        assert_eq!(w["size"], "你好 XShell".len());
        let r = f
            .call("fs.read", json!({ "dir": "g-own", "rel": "notes/hi.txt" }))
            .unwrap();
        assert_eq!(r["data"], "你好 XShell");
        assert_eq!(r["encoding"], "utf8");
    }

    #[test]
    fn write_read_roundtrip_base64() {
        let f = Fixture::new("rw");
        let payload = crate::util::b64(&[0u8, 1, 2, 250, 255]);
        f.call(
            "fs.write",
            json!({ "dir": "g-own", "rel": "bin.dat", "data": payload, "encoding": "base64" }),
        )
        .unwrap();
        let r = f
            .call(
                "fs.read",
                json!({ "dir": "g-own", "rel": "bin.dat", "encoding": "base64" }),
            )
            .unwrap();
        assert_eq!(r["data"], payload);
        assert_eq!(r["size"], 5);
    }

    #[test]
    fn list_puts_directories_first() {
        let f = Fixture::new("rw");
        f.call("fs.mkdir", json!({ "dir": "g-own", "rel": "docs" }))
            .unwrap();
        f.call(
            "fs.write",
            json!({ "dir": "g-own", "rel": "a.txt", "data": "x" }),
        )
        .unwrap();
        let r = f.call("fs.list", json!({ "dir": "g-own" })).unwrap();
        let items = r["items"].as_array().unwrap();
        assert_eq!(items[0]["name"], "docs");
        assert_eq!(items[0]["is_dir"], true);
        assert_eq!(items[1]["name"], "a.txt");
    }

    #[test]
    fn stat_reports_size_and_missing() {
        let f = Fixture::new("rw");
        f.call(
            "fs.write",
            json!({ "dir": "g-own", "rel": "x.txt", "data": "abc" }),
        )
        .unwrap();
        let s = f
            .call("fs.stat", json!({ "dir": "g-own", "rel": "x.txt" }))
            .unwrap();
        assert_eq!(s["exists"], true);
        assert_eq!(s["is_dir"], false);
        assert_eq!(s["size"], 3);
        assert!(s["modified_ms"].as_i64().unwrap() > 0);

        let missing = f
            .call("fs.stat", json!({ "dir": "g-own", "rel": "nope.txt" }))
            .unwrap();
        assert_eq!(missing["exists"], false);
    }

    #[test]
    fn remove_file_and_tree() {
        let f = Fixture::new("rw");
        f.call("fs.mkdir", json!({ "dir": "g-own", "rel": "d/e" }))
            .unwrap();
        f.call(
            "fs.write",
            json!({ "dir": "g-own", "rel": "d/e/f.txt", "data": "x" }),
        )
        .unwrap();
        f.call(
            "fs.remove",
            json!({ "dir": "g-own", "rel": "d", "recursive": true }),
        )
        .unwrap();
        let s = f
            .call("fs.stat", json!({ "dir": "g-own", "rel": "d" }))
            .unwrap();
        assert_eq!(s["exists"], false);
    }

    #[test]
    fn unknown_grant_is_eperm() {
        let f = Fixture::new("rw");
        expect_code(f.call("fs.list", json!({ "dir": "not-a-grant" })), "EPERM");
    }

    #[test]
    fn path_escape_is_rejected_before_touching_disk() {
        let f = Fixture::new("rw");
        std::fs::write(f.root.join("shell.db"), b"sentinel").unwrap();
        expect_code(
            f.call(
                "fs.write",
                json!({ "dir": "g-own", "rel": "../shell.db", "data": "boom" }),
            ),
            "EINVAL",
        );
        assert_eq!(
            std::fs::read(f.root.join("shell.db")).unwrap(),
            b"sentinel".to_vec()
        );

        expect_code(
            f.call(
                "fs.read",
                json!({ "dir": "g-own", "rel": "../../shell.db" }),
            ),
            "EINVAL",
        );
        expect_code(
            f.call(
                "fs.read",
                json!({ "dir": "g-own", "rel": "C:/Windows/win.ini" }),
            ),
            "EINVAL",
        );
        expect_code(
            f.call("fs.list", json!({ "dir": "g-own", "rel": "CON" })),
            "EINVAL",
        );
    }

    #[test]
    fn rel_is_required_for_file_operations_but_not_list() {
        let f = Fixture::new("rw");
        for cap in ["fs.read", "fs.write", "fs.mkdir", "fs.remove"] {
            let mut args = json!({ "dir": "g-own" });
            if cap == "fs.write" {
                args["data"] = json!("x");
            }
            expect_code(f.call(cap, args), "EINVAL");
        }
        // fs.list 允许省略 rel（列出授权根）。
        assert!(f.call("fs.list", json!({ "dir": "g-own" })).is_ok());
    }

    #[test]
    fn readonly_grant_rejects_writes() {
        let f = Fixture::new("ro");
        expect_code(
            f.call(
                "fs.write",
                json!({ "dir": "g-own", "rel": "a.txt", "data": "x" }),
            ),
            "EROFS",
        );
        expect_code(
            f.call("fs.mkdir", json!({ "dir": "g-own", "rel": "d" })),
            "EROFS",
        );
        expect_code(
            f.call("fs.remove", json!({ "dir": "g-own", "rel": "a.txt" })),
            "EROFS",
        );
        // 只读目录仍可读。
        assert!(f.call("fs.list", json!({ "dir": "g-own" })).is_ok());
    }

    #[test]
    fn missing_target_is_enoent() {
        let f = Fixture::new("rw");
        expect_code(
            f.call("fs.read", json!({ "dir": "g-own", "rel": "nope.txt" })),
            "ENOENT",
        );
        expect_code(
            f.call("fs.remove", json!({ "dir": "g-own", "rel": "nope.txt" })),
            "ENOENT",
        );
    }

    #[test]
    fn unknown_cap_and_encoding_are_rejected() {
        let f = Fixture::new("rw");
        expect_code(f.call("net.request", json!({})), "EUNSUPPORTED");
        expect_code(
            f.call(
                "fs.read",
                json!({ "dir": "g-own", "rel": "x.txt", "encoding": "utf16" }),
            ),
            "EINVAL",
        );
    }

    #[test]
    fn oversized_write_is_rejected() {
        let f = Fixture::new("rw");
        let big = "x".repeat(MAX_IO + 1);
        expect_code(
            f.call(
                "fs.write",
                json!({ "dir": "g-own", "rel": "big.txt", "data": big }),
            ),
            "ETOOLARGE",
        );
    }

    #[test]
    fn sys_info_and_dirs_are_readonly_views() {
        let f = Fixture::new("rw");
        let info = f.call("sys.info", json!({})).unwrap();
        assert_eq!(info["app_id"], APP);
        assert_eq!(info["origin"], ORIGIN);
        assert_eq!(info["shell_version"], crate::model::SHELL_VERSION);
        assert_eq!(info["dirs"].as_array().unwrap().len(), 2);

        let dirs = f.call("fs.dirs", json!({})).unwrap();
        assert_eq!(dirs.as_array().unwrap().len(), 2);
        assert_eq!(dirs[0]["source"], "own");
    }
}
