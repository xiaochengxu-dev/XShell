//! App 页面级用户凭据的壳管理：元数据在 `<DataRoot>/secrets/page/<app_id>.json`，
//! 字段值放 Windows 凭据管理器（每个 credential id 一条通用凭据）。
//!
//! 页面能建/改/列/删自己的凭据，但**拿不到字段值**；后续的代理能力在壳内读取值并使用。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::credstore;

pub const MAX_CREDENTIALS: usize = 64;
const MAX_FIELDS: usize = 16;
const MAX_FIELD_NAME: usize = 40;
const MAX_FIELD_VALUE: usize = 1024;
const MAX_BLOB: usize = 2400;

/// Windows 凭据管理器在测试/高频调用场景下对并发读写不稳；页面凭据的 CM 访问串行化。
static CM_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PageCredentialMeta {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub label: String,
    /// 只存字段名，不存值。
    #[serde(default)]
    pub fields: Vec<String>,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PageCredentialFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    credentials: Vec<PageCredentialMeta>,
}

fn valid_app_id(app_id: &str) -> bool {
    !app_id.is_empty()
        && app_id.len() <= 80
        && app_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn valid_kind(kind: &str) -> bool {
    !kind.is_empty()
        && kind.len() <= 32
        && kind
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn valid_field_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_FIELD_NAME
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

fn page_dir(root: &Path) -> PathBuf {
    root.join("secrets").join("page")
}

fn meta_path(root: &Path, app_id: &str) -> Result<PathBuf, String> {
    if !valid_app_id(app_id) {
        return Err("App id 不合法".into());
    }
    Ok(page_dir(root).join(format!("{app_id}.json")))
}

fn target_name(app_id: &str, id: &str) -> String {
    format!("xshell/page/{app_id}/{id}")
}

fn load_file(root: &Path, app_id: &str) -> Result<PageCredentialFile, String> {
    let path = meta_path(root, app_id)?;
    let raw = match std::fs::read_to_string(&path) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(PageCredentialFile::default());
        }
        Err(e) => return Err(format!("读取页面凭据索引失败：{e}")),
    };
    let mut file: PageCredentialFile =
        serde_json::from_str(&raw).map_err(|e| format!("页面凭据索引损坏：{e}"))?;
    if file.version == 0 {
        file.version = 1;
    }
    Ok(file)
}

fn save_file(root: &Path, app_id: &str, file: &PageCredentialFile) -> Result<(), String> {
    let path = meta_path(root, app_id)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建页面凭据目录失败：{e}"))?;
    }
    let body =
        serde_json::to_vec_pretty(file).map_err(|e| format!("序列化页面凭据索引失败：{e}"))?;
    let tmp = path.with_extension(format!(
        "json.tmp-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::write(&tmp, body).map_err(|e| format!("写页面凭据索引失败：{e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换页面凭据索引失败：{e}")
    })
}

pub fn list(root: &Path, app_id: &str) -> Result<Vec<PageCredentialMeta>, String> {
    Ok(load_file(root, app_id)?.credentials)
}

pub fn save(
    root: &Path,
    app_id: &str,
    id: &str,
    kind: &str,
    label: &str,
    fields: &Map<String, Value>,
) -> Result<PageCredentialMeta, String> {
    if !crate::secrets::valid_id(id) {
        return Err("credential id 只能是小写字母/数字/-/_，长度 1..40".into());
    }
    let kind = kind.trim();
    if !valid_kind(kind) {
        return Err("credential kind 只能是小写字母/数字/-/_，长度 1..32".into());
    }
    if fields.is_empty() || fields.len() > MAX_FIELDS {
        return Err(format!("credential 需要 1..{MAX_FIELDS} 个字段"));
    }
    let mut clean: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in fields {
        if !valid_field_name(name) {
            return Err(format!("字段名 {name:?} 不合法"));
        }
        let Some(value) = value.as_str() else {
            return Err(format!("字段 {name:?} 的值必须是字符串"));
        };
        if value.len() > MAX_FIELD_VALUE {
            return Err(format!("字段 {name:?} 超过 {MAX_FIELD_VALUE} 字节"));
        }
        clean.insert(name.clone(), value.to_string());
    }
    let blob = serde_json::to_string(&clean).map_err(|e| format!("序列化凭据失败：{e}"))?;
    if blob.len() > MAX_BLOB {
        return Err("凭据字段总量过大，请拆成多个 credential id".into());
    }

    let mut file = load_file(root, app_id)?;
    let exists = file.credentials.iter().any(|c| c.id == id);
    if !exists && file.credentials.len() >= MAX_CREDENTIALS {
        return Err(format!("每个 App 最多 {MAX_CREDENTIALS} 个凭据"));
    }
    let target = target_name(app_id, id);
    {
        let _guard = CM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        credstore::write_generic(&target, "xshell-page", &blob)?;
    }
    let meta = PageCredentialMeta {
        id: id.to_string(),
        kind: kind.to_string(),
        label: label.trim().chars().take(100).collect(),
        fields: clean.keys().cloned().collect(),
        updated_at: crate::util::now_ms(),
    };
    if let Some(old) = file.credentials.iter_mut().find(|c| c.id == id) {
        *old = meta.clone();
    } else {
        file.credentials.push(meta.clone());
    }
    save_file(root, app_id, &file)?;
    Ok(meta)
}

/// 只覆盖传入字段；未传入的保留。页面拿不到旧值，但可以安全地只更新一个字段。
pub fn patch(
    root: &Path,
    app_id: &str,
    id: &str,
    fields: &Map<String, Value>,
) -> Result<PageCredentialMeta, String> {
    if !crate::secrets::valid_id(id) {
        return Err("credential id 不合法".into());
    }
    if fields.is_empty() {
        return Err("patch 至少需要一个字段".into());
    }
    let file = load_file(root, app_id)?;
    let meta = file
        .credentials
        .iter()
        .find(|c| c.id == id)
        .cloned()
        .ok_or_else(|| "凭据不存在".to_string())?;
    let existing = read_fields(root, app_id, id)?;
    let mut merged: Map<String, Value> = existing
        .into_iter()
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    for (k, v) in fields {
        merged.insert(k.clone(), v.clone());
    }
    save(root, app_id, id, &meta.kind, &meta.label, &merged)
}

pub fn delete(root: &Path, app_id: &str, id: &str) -> Result<bool, String> {
    if !crate::secrets::valid_id(id) {
        return Err("credential id 不合法".into());
    }
    let mut file = load_file(root, app_id)?;
    let before = file.credentials.len();
    file.credentials.retain(|c| c.id != id);
    let removed = file.credentials.len() != before;
    if removed {
        save_file(root, app_id, &file)?;
        let _guard = CM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = credstore::delete_generic(&target_name(app_id, id));
    }
    Ok(removed)
}

/// 壳内部使用；页面 API 不暴露。字段值按 JSON 对象返回。
#[allow(dead_code)]
pub fn read_fields(
    root: &Path,
    app_id: &str,
    id: &str,
) -> Result<BTreeMap<String, String>, String> {
    let file = load_file(root, app_id)?;
    if !file.credentials.iter().any(|c| c.id == id) {
        return Err("凭据不存在".into());
    }
    let (_, pass) = {
        let _guard = CM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        credstore::read_generic(&target_name(app_id, id))?
    };
    let value: BTreeMap<String, String> =
        serde_json::from_str(&pass).map_err(|e| format!("凭据内容损坏：{e}"))?;
    Ok(value)
}

pub fn delete_all(root: &Path, app_id: &str) -> Result<(), String> {
    let file = load_file(root, app_id)?;
    {
        let _guard = CM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for c in &file.credentials {
            let _ = credstore::delete_generic(&target_name(app_id, &c.id));
        }
    }
    let path = meta_path(root, app_id)?;
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| format!("删除页面凭据索引失败：{e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_root() -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "xshell-page-secrets-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn metadata_is_listed_without_values() {
        let root = temp_root();
        let fields = json!({"user":"alice","pass":"s3cret"})
            .as_object()
            .unwrap()
            .clone();
        let meta = save(&root, "app-1", "notes-webdav", "webdav", "Notes", &fields).unwrap();
        assert_eq!(meta.fields, vec!["pass".to_string(), "user".to_string()]);
        let listed = list(&root, "app-1").unwrap();
        assert_eq!(listed.len(), 1);
        let raw = std::fs::read_to_string(meta_path(&root, "app-1").unwrap()).unwrap();
        assert!(!raw.contains("alice"));
        assert!(!raw.contains("s3cret"));
        assert_eq!(
            read_fields(&root, "app-1", "notes-webdav")
                .unwrap()
                .get("pass"),
            Some(&"s3cret".to_string())
        );
        let patched = patch(
            &root,
            "app-1",
            "notes-webdav",
            &json!({"pass":"updated"}).as_object().unwrap().clone(),
        )
        .unwrap();
        assert_eq!(patched.fields, vec!["pass".to_string(), "user".to_string()]);
        let after = read_fields(&root, "app-1", "notes-webdav").unwrap();
        assert_eq!(after.get("pass"), Some(&"updated".to_string()));
        assert_eq!(after.get("user"), Some(&"alice".to_string()));
        assert!(delete(&root, "app-1", "notes-webdav").unwrap());
        assert!(list(&root, "app-1").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
