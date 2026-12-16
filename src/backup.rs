//! v0.9：壳状态备份 / 恢复（元数据 + 固定 App 配置）。
//!
//! 每个 App 的配置固定为 `<AppData>/config.json`（见 `docs/应用配置规范.md`），不再按
//! 文件名猜、也不依赖 manifest 声明。敏感字段（password / secret / token 等）在写 COS
//! 前会被剥掉，恢复时与本地配置合并、保留本地凭据值。
//! 插件数据默认不备份；只有 `<AppData>/plugin-data/<id>/backup.json` 声明 `manual`/`auto`
//! 时才按快照类型进入。**不写凭据值、未声明的 App 私有数据、目录授权 / 下载历史 / 审计日志**。
//! 恢复不会静默安装缺失的 App；但会把备份里的 App 配置（及声明过的插件数据）预置到数据目录。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::core::Core;
use crate::model::{
    AppRecord, HotkeyBinding, NetHost, NetType, OverlayPref, StorageBinding, StorageOverride,
    WindowPref,
};
use crate::paths::PanelPref;
use crate::secrets::Profile;

pub const SCHEMA_VERSION: u32 = 1;
pub const PREFIX: &str = "xshell/backups/";
/// App 的固定配置文件（相对 App 私有数据目录）。
pub const APP_CONFIG_FILE: &str = "config.json";
pub const MAX_APP_CONFIG_BYTES: u64 = 1024 * 1024;
/// App 的插件数据根目录（`<AppData>/plugin-data/<plugin_id>/`）。
pub const PLUGIN_DATA_DIR: &str = "plugin-data";
/// 插件数据目录内的备份声明文件；只有声明 `manual`/`auto` 才进入快照。
pub const PLUGIN_DATA_DECL: &str = "backup.json";
pub const MAX_PLUGIN_DATA_FILES: usize = 64;
pub const MAX_PLUGIN_DATA_FILE_BYTES: u64 = 256 * 1024;
pub const MAX_PLUGIN_DATA_BYTES: u64 = 512 * 1024;
pub const MAX_PLUGIN_DATA_TOTAL_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ShellConfigState {
    panel: PanelPref,
    autostart: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ConfigFileEntry {
    app_id: String,
    rel: String,
    sha256: String,
    size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PluginDataFile {
    rel: String,
    sha256: String,
    size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PluginDataEntry {
    app_id: String,
    plugin_id: String,
    /// `manual` 或 `auto`；`none` 不进入快照。
    mode: String,
    files: Vec<PluginDataFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BuiltinConfigEntry {
    id: String,
    config: Value,
}

#[derive(Default)]
struct ProfilePlan {
    final_map: HashMap<String, crate::secrets::Profile>,
    additions: Vec<crate::secrets::Profile>,
    conflicts: Vec<Value>,
    invalid: Vec<Value>,
    items: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct State {
    schema_version: u32,
    #[serde(default)]
    created_at: i64,
    #[serde(default = "default_backup_kind")]
    kind: String,
    #[serde(default)]
    device_id: String,
    #[serde(default)]
    content_hash: String,
    #[serde(default)]
    shell_version: String,
    #[serde(default)]
    device: String,
    #[serde(default)]
    apps: Vec<AppRecord>,
    #[serde(default)]
    perm_grants: Vec<(String, String)>,
    #[serde(default)]
    window_prefs: Vec<WindowPref>,
    #[serde(default)]
    overlay_prefs: Vec<OverlayPref>,
    #[serde(default)]
    hotkey_bindings: Vec<HotkeyBinding>,
    #[serde(default)]
    net_hosts: Vec<NetHost>,
    #[serde(default)]
    net_types: Vec<NetType>,
    #[serde(default)]
    svc_secrets: Vec<(String, String, String)>,
    #[serde(default)]
    svc_approvals: Vec<(String, String, String)>,
    #[serde(default)]
    storage_bindings: Vec<StorageBinding>,
    #[serde(default)]
    storage_overrides: Vec<StorageOverride>,
    #[serde(default)]
    profiles: Vec<Profile>,
    #[serde(default)]
    plugin_data: Vec<PluginDataEntry>,
    #[serde(default)]
    shell_config: ShellConfigState,
    #[serde(default)]
    plugins: Vec<Value>,
    /// 壳内置插件的非机密配置。只记录、不自动恢复（连接配置是本机信任锚）。
    #[serde(default)]
    builtin_configs: Vec<BuiltinConfigEntry>,
    #[serde(default)]
    config_files: Vec<ConfigFileEntry>,
    #[serde(default)]
    config_warnings: Vec<String>,
}

fn default_backup_kind() -> String {
    "manual".into()
}

fn valid_backup_kind(kind: &str) -> bool {
    matches!(kind, "manual" | "auto" | "safety")
}

fn kind_from_id(id: &str) -> &'static str {
    if id.ends_with("-auto") {
        "auto"
    } else if id.ends_with("-safety") {
        "safety"
    } else {
        "manual"
    }
}

fn unsigned_allowed_as_legacy(state: &State) -> bool {
    state.device_id.is_empty() && state.content_hash.is_empty()
}

fn state_app_ids(state: &State) -> HashSet<String> {
    let mut ids = HashSet::new();
    for a in &state.apps {
        ids.insert(a.app_id.clone());
    }
    for (app_id, _) in &state.perm_grants {
        ids.insert(app_id.clone());
    }
    for p in &state.window_prefs {
        ids.insert(p.app_id.clone());
    }
    for p in &state.overlay_prefs {
        ids.insert(p.app_id.clone());
    }
    for h in &state.hotkey_bindings {
        ids.insert(h.app_id.clone());
    }
    for (app_id, _, _) in &state.svc_secrets {
        ids.insert(app_id.clone());
    }
    for b in &state.storage_bindings {
        ids.insert(b.app_id.clone());
    }
    for o in &state.storage_overrides {
        ids.insert(o.app_id.clone());
    }
    for f in &state.config_files {
        ids.insert(f.app_id.clone());
    }
    for (app_id, _, _) in &state.svc_approvals {
        ids.insert(app_id.clone());
    }
    for d in &state.plugin_data {
        ids.insert(d.app_id.clone());
    }
    ids
}

const META_DEVICE_ID: &str = "backup.device_id";
pub const META_LAST_AUTO_HASH: &str = "backup.last_auto_hash";
pub const META_LAST_AUTO_ID: &str = "backup.last_auto_id";
pub const META_LAST_AUTO_AT: &str = "backup.last_auto_at";
pub const META_PENDING_SYNC: &str = "backup.pending_sync";
pub const META_SYNC_LAST_SEEN: &str = "backup.sync_last_seen";
pub const META_SYNC_LAST_CHECK: &str = "backup.sync_last_check";
pub const META_SYNC_ERROR: &str = "backup.sync_error";

fn backup_device_id(core: &Core) -> Result<String, String> {
    if let Some(id) = core
        .db
        .get_meta(META_DEVICE_ID)
        .map_err(|e| e.to_string())?
        && !id.trim().is_empty()
    {
        return Ok(id);
    }
    let id = format!("{}{}", crate::util::new_token(), crate::util::now_ms());
    core.db
        .set_meta(META_DEVICE_ID, &id)
        .map_err(|e| e.to_string())?;
    Ok(id)
}

fn strip_volatile_fields(v: &mut Value) {
    match v {
        Value::Object(map) => {
            map.remove("approved_at");
            map.remove("updated_at");
            for value in map.values_mut() {
                strip_volatile_fields(value);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_volatile_fields(item);
            }
        }
        _ => {}
    }
}

fn state_content_hash(state: &State) -> Result<String, String> {
    let mut v = serde_json::to_value(state).map_err(|e| e.to_string())?;
    if let Some(map) = v.as_object_mut() {
        for key in [
            "created_at",
            "shell_version",
            "device",
            "kind",
            "device_id",
            "content_hash",
            "config_warnings",
        ] {
            map.remove(key);
        }
    }
    strip_volatile_fields(&mut v);
    let bytes = serde_json::to_vec(&v).map_err(|e| e.to_string())?;
    Ok(crate::util::sha256_hex(&bytes))
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// COS `LastModified`（`2026-12-16T00:00:00.000Z`）→ 毫秒；不认识的格式返回 None。
fn cos_stamp_ms(raw: &str) -> Option<i64> {
    let b = raw.as_bytes();
    if b.len() < 19
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let num = |start: usize, len: usize| -> Option<i64> {
        b.get(start..start + len)?.iter().try_fold(0i64, |acc, c| {
            if c.is_ascii_digit() {
                Some(acc * 10 + i64::from(*c - b'0'))
            } else {
                None
            }
        })
    };
    let year = num(0, 4)?;
    let month = num(5, 2)?;
    let day = num(8, 2)?;
    let hour = num(11, 2)?;
    let minute = num(14, 2)?;
    let second = num(17, 2)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    Some((days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 + second) * 1000)
}

struct BackupFile {
    key: String,
    bytes: Vec<u8>,
}

struct BackupRow {
    id: String,
    size: u64,
    last_modified: String,
    kind: &'static str,
}

pub fn valid_backup_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn now_ms() -> i64 {
    crate::util::now_ms()
}

fn valid_app_id(id: &str) -> bool {
    id.len() == 16
        && id
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

fn load_builtin_configs(core: &Core) -> Result<Vec<BuiltinConfigEntry>, String> {
    let store = crate::cos::ConfigStore::new(&core.data_root.root);
    if !store.path().exists() {
        return Ok(Vec::new());
    }
    let config =
        serde_json::to_value(store.load()).map_err(|e| format!("序列化内置插件配置失败：{e}"))?;
    Ok(vec![BuiltinConfigEntry {
        id: "cos".to_string(),
        config,
    }])
}

fn key_tokens(key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = key.chars().collect();
    for (i, ch) in chars.iter().copied().enumerate() {
        if ch.is_alphanumeric() {
            let prev = i.checked_sub(1).and_then(|j| chars.get(j)).copied();
            let next = chars.get(i + 1).copied();
            let prev_is_word = prev.is_some_and(|c| c.is_lowercase() || c.is_numeric());
            let prev_is_upper = prev.is_some_and(|c| c.is_uppercase());
            let next_is_lower = next.is_some_and(|c| c.is_lowercase());
            if !cur.is_empty()
                && ch.is_uppercase()
                && (prev_is_word || (prev_is_upper && next_is_lower))
            {
                out.push(std::mem::take(&mut cur));
            }
            cur.extend(ch.to_lowercase());
        } else {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn is_sensitive_key(key: &str) -> bool {
    const EXACT: &[&str] = &[
        "pass",
        "pwd",
        "passwd",
        "passphrase",
        "password",
        "secret",
        "token",
        "bearer",
        "auth",
        "key",
        "apikey",
        "accesskey",
        "privatekey",
        "session",
        "cookie",
        "credential",
        "authorization",
    ];
    const PREFIXES: &[&str] = &[
        "pass",
        "pwd",
        "secret",
        "clientsecret",
        "secretkey",
        "token",
        "session",
        "cookie",
        "credential",
        "authorization",
        "apikey",
        "accesskey",
        "privatekey",
        "bearer",
    ];
    key_tokens(key)
        .iter()
        .any(|t| EXACT.contains(&t.as_str()) || PREFIXES.iter().any(|p| t.starts_with(p)))
}

fn strip_sensitive(v: &mut Value) -> usize {
    match v {
        Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            let mut removed = 0;
            for k in keys {
                if is_sensitive_key(&k) {
                    map.remove(&k);
                    removed += 1;
                } else if let Some(child) = map.get_mut(&k) {
                    removed += strip_sensitive(child);
                }
            }
            removed
        }
        Value::Array(items) => items.iter_mut().map(strip_sensitive).sum(),
        _ => 0,
    }
}

/// 把 JSON 配置里的敏感字段剥掉再上传；返回（要落 COS 的字节，剥掉字段数）。
fn sanitize_json_config(bytes: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let mut v: Value = serde_json::from_slice(bytes).map_err(|e| format!("不是合法 JSON：{e}"))?;
    let removed = strip_sensitive(&mut v);
    if removed == 0 {
        Ok((bytes.to_vec(), 0))
    } else {
        let out = serde_json::to_vec_pretty(&v).map_err(|e| format!("序列化失败：{e}"))?;
        Ok((out, removed))
    }
}

fn valid_plugin_id(id: &str) -> bool {
    let mut chars = id.chars();
    matches!(chars.next(), Some('a'..='z'))
        && id.len() >= 2
        && id.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn plugin_manifest_path(app_root: &Path, data_root: &Path, id: &str) -> Option<PathBuf> {
    for path in [
        app_root.join("plugins").join(id).join("plugin.json"),
        data_root.join("plugins").join(id).join("plugin.json"),
    ] {
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn plugin_secret_fields(path: &Path) -> Vec<String> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Vec::new();
    };
    if meta.len() > 64 * 1024 {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let Some(list) = v.get("config").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|f| {
            let secret = f.get("secret").and_then(Value::as_bool) == Some(true)
                || f.get("type").and_then(Value::as_str) == Some("password");
            if secret {
                f.get("key").and_then(Value::as_str).map(str::to_string)
            } else {
                None
            }
        })
        .collect()
}

fn strip_plugin_secret_fields(app_root: &Path, data_root: &Path, v: &mut Value) -> usize {
    let Some(plugins) = v.get_mut("plugins").and_then(Value::as_object_mut) else {
        return 0;
    };
    let mut removed = 0;
    for (id, entry) in plugins.iter_mut() {
        if !valid_plugin_id(id) {
            continue;
        }
        let Some(manifest) = plugin_manifest_path(app_root, data_root, id) else {
            continue;
        };
        let fields = plugin_secret_fields(&manifest);
        if fields.is_empty() {
            continue;
        }
        let Some(config) = entry.get_mut("config").and_then(Value::as_object_mut) else {
            continue;
        };
        for key in fields {
            if config.remove(&key).is_some() {
                removed += 1;
            }
        }
    }
    removed
}

/// App 配置专用脱敏：通用敏感键规则 + 可用插件清单里的 `secret:true` 字段。
/// 远端 L1 插件清单不在本地可读范围时，仍依赖通用规则与 App 迁移时不自带凭据。
fn sanitize_app_config(
    app_root: &Path,
    data_root: &Path,
    bytes: &[u8],
) -> Result<(Vec<u8>, usize), String> {
    let mut v: Value = serde_json::from_slice(bytes).map_err(|e| format!("不是合法 JSON：{e}"))?;
    let mut removed = strip_sensitive(&mut v);
    removed += strip_plugin_secret_fields(app_root, data_root, &mut v);
    if removed == 0 {
        Ok((bytes.to_vec(), 0))
    } else {
        let out = serde_json::to_vec_pretty(&v).map_err(|e| format!("序列化失败：{e}"))?;
        Ok((out, removed))
    }
}

fn merge_json_value(dst: &mut Value, src: &Value) {
    match dst {
        Value::Object(d) => {
            if let Value::Object(s) = src {
                for (k, v) in s {
                    match d.get_mut(k) {
                        Some(existing) if existing.is_object() && v.is_object() => {
                            merge_json_value(existing, v);
                        }
                        _ => {
                            d.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
        }
        Value::Array(d) => {
            if let Value::Array(s) = src {
                *d = s.clone();
            }
        }
        _ => *dst = src.clone(),
    }
}

fn merge_json_config(current: Option<&[u8]>, backup: &[u8]) -> Result<Vec<u8>, String> {
    let backup_v: Value =
        serde_json::from_slice(backup).map_err(|e| format!("备份不是合法 JSON：{e}"))?;
    let mut v = match current {
        Some(bytes) => {
            serde_json::from_slice(bytes).map_err(|e| format!("本地配置不是合法 JSON：{e}"))?
        }
        None => backup_v.clone(),
    };
    if current.is_some() {
        let same_shape = matches!(
            (&v, &backup_v),
            (Value::Object(_), Value::Object(_)) | (Value::Array(_), Value::Array(_))
        );
        if !same_shape {
            return Err("本地配置与备份顶层结构不一致，跳过".into());
        }
        merge_json_value(&mut v, &backup_v);
    }
    serde_json::to_vec_pretty(&v).map_err(|e| format!("序列化失败：{e}"))
}

fn plugin_data_mode(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(PLUGIN_DATA_DECL)).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let mode = v.get("data")?.as_str()?.trim().to_ascii_lowercase();
    if matches!(mode.as_str(), "none" | "manual" | "auto") {
        Some(mode)
    } else {
        None
    }
}

fn walk_plugin_data(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<(String, PathBuf)>,
    limit: usize,
    label: &str,
) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{label} 读取失败: {e}"))?;
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().to_string();
        if prefix.is_empty() && name == PLUGIN_DATA_DECL {
            continue;
        }
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let ft = e
            .file_type()
            .map_err(|e| format!("{label} 读取文件类型失败: {e}"))?;
        if ft.is_symlink() {
            return Err(format!("{label}/{rel} 是符号链接，跳过"));
        }
        if ft.is_dir() {
            walk_plugin_data(&e.path(), &rel, out, limit, label)?;
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        if out.len() >= limit {
            return Err(format!("{label} 数据文件超过 {limit} 个，跳过"));
        }
        out.push((rel, e.path()));
    }
    Ok(())
}

fn scan_plugin_data(
    core: &Core,
    apps: &[AppRecord],
    kind: &str,
    warnings: &mut Vec<String>,
) -> (Vec<PluginDataEntry>, Vec<BackupFile>) {
    let mut entries = Vec::new();
    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    for app in apps {
        let root = core
            .data_root
            .app_data_dir(&app.app_id)
            .join(PLUGIN_DATA_DIR);
        let Ok(rd) = std::fs::read_dir(&root) else {
            continue;
        };
        let mut dirs: Vec<_> = rd.flatten().filter(|e| e.path().is_dir()).collect();
        dirs.sort_by_key(|e| e.file_name());
        for e in dirs {
            let plugin_id = e.file_name().to_string_lossy().to_string();
            if !crate::pkg::valid_id(&plugin_id) {
                continue;
            }
            let Some(mode) = plugin_data_mode(&e.path()) else {
                continue;
            };
            if mode == "none" || (kind == "auto" && mode != "auto") {
                continue;
            }
            let label = format!("插件数据 {}/{}", app.app_id, plugin_id);
            let mut found = Vec::new();
            if let Err(err) =
                walk_plugin_data(&e.path(), "", &mut found, MAX_PLUGIN_DATA_FILES, &label)
            {
                warnings.push(err);
                continue;
            }
            if found.is_empty() {
                continue;
            }
            let mut per_bytes = 0u64;
            let mut item_files = Vec::new();
            let mut item_backup = Vec::new();
            let mut ok = true;
            for (rel, path) in &found {
                let Ok(norm) = crate::util::normalize_rel_path(rel) else {
                    warnings.push(format!("{label}/{rel} 路径不合法，跳过"));
                    ok = false;
                    break;
                };
                let Ok(meta) = std::fs::symlink_metadata(path) else {
                    warnings.push(format!("{label}/{rel} 读取失败，跳过"));
                    ok = false;
                    break;
                };
                if !meta.is_file() {
                    warnings.push(format!("{label}/{rel} 不是普通文件，跳过"));
                    ok = false;
                    break;
                }
                if meta.len() > MAX_PLUGIN_DATA_FILE_BYTES {
                    warnings.push(format!(
                        "{label}/{rel} 超过 {} KiB，跳过",
                        MAX_PLUGIN_DATA_FILE_BYTES / 1024
                    ));
                    ok = false;
                    break;
                }
                per_bytes += meta.len();
                if per_bytes > MAX_PLUGIN_DATA_BYTES {
                    warnings.push(format!(
                        "{label} 超过 {} KiB，跳过",
                        MAX_PLUGIN_DATA_BYTES / 1024
                    ));
                    ok = false;
                    break;
                }
                if total_bytes + per_bytes > MAX_PLUGIN_DATA_TOTAL_BYTES {
                    warnings.push(format!(
                        "{label} 让插件数据总量超过 {} MiB，跳过",
                        MAX_PLUGIN_DATA_TOTAL_BYTES / 1024 / 1024
                    ));
                    ok = false;
                    break;
                }
                let Ok(bytes) = std::fs::read(path) else {
                    warnings.push(format!("{label}/{rel} 读取失败，跳过"));
                    ok = false;
                    break;
                };
                let sha = crate::util::sha256_hex(&bytes);
                item_files.push(PluginDataFile {
                    rel: norm.clone(),
                    sha256: sha,
                    size: bytes.len() as u64,
                });
                item_backup.push(BackupFile {
                    key: format!("apps/{}/plugin-data/{}/{}", app.app_id, plugin_id, norm),
                    bytes,
                });
            }
            if !ok {
                continue;
            }
            total_bytes += per_bytes;
            entries.push(PluginDataEntry {
                app_id: app.app_id.clone(),
                plugin_id,
                mode,
                files: item_files,
            });
            files.extend(item_backup);
        }
    }
    (entries, files)
}

fn build_state(core: &Core, kind: &str) -> Result<(State, Vec<BackupFile>), String> {
    if !valid_backup_kind(kind) {
        return Err(format!("未知的快照类型：{kind}"));
    }
    let db = &core.db;
    let device_id = backup_device_id(core)?;
    let apps = db.list_apps().map_err(|e| e.to_string())?;
    let perm_grants = db.list_all_grants().map_err(|e| e.to_string())?;
    let window_prefs = db.list_all_window_prefs().map_err(|e| e.to_string())?;
    let overlay_prefs = db.list_all_overlay_prefs().map_err(|e| e.to_string())?;
    let hotkey_bindings = db.list_all_hotkeys().map_err(|e| e.to_string())?;
    let net_hosts = db.list_all_net_hosts().map_err(|e| e.to_string())?;
    let net_types = db.list_all_net_types().map_err(|e| e.to_string())?;
    let svc_secrets = db.list_all_svc_secrets().map_err(|e| e.to_string())?;
    let svc_approvals = db.list_all_svc_approvals().map_err(|e| e.to_string())?;
    let storage_bindings = db.list_storage_bindings().map_err(|e| e.to_string())?;
    let storage_overrides = db.list_storage_overrides().map_err(|e| e.to_string())?;
    let profiles = crate::secrets::Profiles::new(&core.data_root.root).load();
    let shell_config = crate::paths::load_config();

    let mut files = Vec::new();
    let mut entries = Vec::new();
    let mut warnings = Vec::new();
    for app in &apps {
        let root = core.data_root.app_data_dir(&app.app_id);
        if !root.is_dir() {
            continue;
        }
        let Ok(root_real) = root.canonicalize() else {
            continue;
        };
        let path = root.join(APP_CONFIG_FILE);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                warnings.push(format!(
                    "{}：{} 读元数据失败：{e}",
                    app.name, APP_CONFIG_FILE
                ));
                continue;
            }
        };
        if !meta.is_file() {
            warnings.push(format!(
                "{}：{} 不是普通文件，跳过",
                app.name, APP_CONFIG_FILE
            ));
            continue;
        }
        let Ok(real) = path.canonicalize() else {
            warnings.push(format!(
                "{}：{} 无法解析路径，跳过",
                app.name, APP_CONFIG_FILE
            ));
            continue;
        };
        if !real.starts_with(&root_real) {
            warnings.push(format!(
                "{}：{} 越出 App 数据目录，跳过",
                app.name, APP_CONFIG_FILE
            ));
            continue;
        }
        if meta.len() > MAX_APP_CONFIG_BYTES {
            warnings.push(format!(
                "{}：{} 超过 1 MiB，跳过",
                app.name, APP_CONFIG_FILE
            ));
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            warnings.push(format!("{}：{} 读取失败，跳过", app.name, APP_CONFIG_FILE));
            continue;
        };
        let (bytes, removed) = match sanitize_app_config(&root, &core.data_root.root, &bytes) {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!("{}：{} 跳过（{e}）", app.name, APP_CONFIG_FILE));
                continue;
            }
        };
        if removed > 0 {
            warnings.push(format!(
                "{}：{} 去掉了 {removed} 个敏感字段（不进入备份）",
                app.name, APP_CONFIG_FILE
            ));
        }
        if bytes.len() as u64 > MAX_APP_CONFIG_BYTES {
            warnings.push(format!(
                "{}：{} 超过 1 MiB，跳过",
                app.name, APP_CONFIG_FILE
            ));
            continue;
        }
        let sha = crate::util::sha256_hex(&bytes);
        entries.push(ConfigFileEntry {
            app_id: app.app_id.clone(),
            rel: APP_CONFIG_FILE.to_string(),
            sha256: sha,
            size: bytes.len() as u64,
        });
        files.push(BackupFile {
            key: format!("apps/{}/config/{}", app.app_id, APP_CONFIG_FILE),
            bytes,
        });
    }

    let (plugin_data, plugin_data_files) = scan_plugin_data(core, &apps, kind, &mut warnings);
    files.extend(plugin_data_files);
    let plugins = plugin_inventory(core);
    let builtin_configs = load_builtin_configs(core)?;
    let mut state = State {
        schema_version: SCHEMA_VERSION,
        created_at: now_ms(),
        kind: kind.to_string(),
        device_id,
        content_hash: String::new(),
        shell_version: crate::model::SHELL_VERSION.to_string(),
        device: std::env::var("COMPUTERNAME").unwrap_or_default(),
        apps,
        perm_grants,
        window_prefs,
        overlay_prefs,
        hotkey_bindings,
        net_hosts,
        net_types,
        svc_secrets,
        svc_approvals,
        storage_bindings,
        storage_overrides,
        profiles,
        plugin_data,
        shell_config: ShellConfigState {
            panel: shell_config.panel.sanitized(),
            autostart: shell_config.autostart,
        },
        plugins,
        builtin_configs,
        config_files: entries,
        config_warnings: warnings,
    };
    state.content_hash = state_content_hash(&state)?;
    Ok((state, files))
}

fn plugin_inventory(core: &Core) -> Vec<Value> {
    let mut out = vec![
        json!({ "scope": "builtin", "id": "credentials" }),
        json!({ "scope": "builtin", "id": "cos" }),
    ];
    if let Ok(rd) = std::fs::read_dir(core.data_root.plugins_dir()) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                let mut item = json!({
                    "scope": "shared",
                    "id": e.file_name().to_string_lossy(),
                    "version": plugin_version(&e.path()),
                });
                if let Some(install) = plugin_install_meta(&e.path()) {
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("install".into(), install);
                    }
                }
                out.push(item);
            }
        }
    }
    if let Ok(apps) = core.db.list_apps() {
        for app in apps {
            let dir = core.data_root.app_data_dir(&app.app_id).join("plugins");
            if let Ok(rd) = std::fs::read_dir(dir) {
                for e in rd.flatten() {
                    if e.path().is_dir() {
                        let mut item = json!({
                            "scope": "app",
                            "app_id": app.app_id,
                            "id": e.file_name().to_string_lossy(),
                            "version": plugin_version(&e.path()),
                        });
                        if let Some(install) = plugin_install_meta(&e.path()) {
                            if let Some(obj) = item.as_object_mut() {
                                obj.insert("install".into(), install);
                            }
                        }
                        out.push(item);
                    }
                }
            }
            // App 上报的 L1（随 App 发版）清单只用于缺失提示；L2 由壳扫描目录，不混入这里。
            if let Ok(Some(raw)) = core
                .db
                .get_meta(&format!("plugin.inventory.{}", app.app_id))
            {
                if let Ok(items) = serde_json::from_str::<Value>(&raw) {
                    if let Some(items) = items.as_array() {
                        for item in items {
                            if let (Some(id), Some(version)) = (
                                item.get("id").and_then(|v| v.as_str()),
                                item.get("version").and_then(|v| v.as_str()),
                            ) {
                                out.push(json!({
                                    "scope": "l1",
                                    "app_id": app.app_id,
                                    "id": id,
                                    "version": version,
                                }));
                            }
                        }
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| {
        let key = |v: &Value| {
            format!(
                "{}\u{1f}{}\u{1f}{}",
                v.get("scope").and_then(|x| x.as_str()).unwrap_or(""),
                v.get("app_id").and_then(|x| x.as_str()).unwrap_or(""),
                v.get("id").and_then(|x| x.as_str()).unwrap_or("")
            )
        };
        key(a).cmp(&key(b))
    });
    out
}

fn plugin_identity(v: &Value) -> Option<(String, String, String)> {
    let scope = v.get("scope")?.as_str()?.to_string();
    let id = v.get("id")?.as_str()?.to_string();
    let app_id = v
        .get("app_id")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    Some((scope, app_id, id))
}

fn plugin_key(scope: &str, app_id: &str, id: &str) -> String {
    format!("{scope}\u{1f}{app_id}\u{1f}{id}")
}

fn missing_plugin_info(state: &State, local: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let local_map: HashMap<String, Option<String>> = local
        .iter()
        .filter_map(|v| {
            let (scope, app_id, id) = plugin_identity(v)?;
            let version = v
                .get("version")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string());
            Some((plugin_key(&scope, &app_id, &id), version))
        })
        .collect();
    let mut missing = Vec::new();
    let mut diffs = Vec::new();
    for p in &state.plugins {
        let Some((scope, app_id, id)) = plugin_identity(p) else {
            continue;
        };
        let key = plugin_key(&scope, &app_id, &id);
        let backup_version = p
            .get("version")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());
        match local_map.get(&key) {
            None => missing.push(json!({
                "scope": scope,
                "app_id": app_id,
                "id": id,
                "backupVersion": backup_version,
            })),
            Some(local_version)
                if backup_version.is_some()
                    && local_version.is_some()
                    && backup_version != *local_version =>
            {
                diffs.push(json!({
                    "scope": scope,
                    "app_id": app_id,
                    "id": id,
                    "backupVersion": backup_version,
                    "localVersion": local_version,
                }));
            }
            _ => {}
        }
    }
    (missing, diffs)
}

fn plugin_version(dir: &Path) -> Value {
    std::fs::read_to_string(dir.join("plugin.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("version").cloned())
        .unwrap_or(Value::Null)
}

fn plugin_install_meta(dir: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(dir.join(".xshell-install.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    if !v.is_object() {
        return None;
    }
    Some(json!({
        "source": v.get("source").cloned().unwrap_or(Value::Null),
        "signed": v.get("signed").cloned().unwrap_or(Value::Null),
        "keyId": v.get("keyId").cloned().unwrap_or(Value::Null),
        "dev": v.get("dev").cloned().unwrap_or(Value::Null),
        "installedAt": v.get("installedAt").cloned().unwrap_or(Value::Null),
    }))
}

/// 创建一份 COS 快照（先传文件，最后传 state.json 作为“提交标记”）。
pub fn create(
    core: &Core,
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
    kind: &str,
) -> Result<Value, String> {
    if !cfg.is_ready() {
        return Err("壳内置 COS 尚未配置（需要启用并填写档案、桶、地域）".into());
    }
    if !valid_backup_kind(kind) {
        return Err(format!("未知的快照类型：{kind}"));
    }
    let (state, files) = build_state(core, kind)?;
    if kind == "auto" {
        // 自动快照不能悄悄跳过读失败的配置：宁可本次不传，保留上一份完整快照。
        if state.config_warnings.iter().any(|w| {
            w.contains("读取失败")
                || w.contains("无法解析路径")
                || w.contains("越出 App 数据目录")
                || w.contains("超过 1 MiB")
                || w.contains("跳过（")
                || w.starts_with("插件数据")
        }) {
            return Err("有 App 配置未能完整读取，跳过本次自动快照（保留上一份完整快照）".into());
        }
        let last_hash = core
            .db
            .get_meta(META_LAST_AUTO_HASH)
            .map_err(|e| e.to_string())?;
        let last_id = core
            .db
            .get_meta(META_LAST_AUTO_ID)
            .map_err(|e| e.to_string())?;
        // 去重不能只看本机 meta：快照可能在别的设备/控制台被删掉。确认最后一份 auto 还在。
        let still_present = last_id.as_deref().is_some_and(|id| {
            fetch_state(client, creds, cfg, id)
                .map(|(s, _, _)| s.content_hash == state.content_hash)
                .unwrap_or(false)
        });
        if last_hash.as_deref() == Some(state.content_hash.as_str()) && still_present {
            core.db
                .set_meta(META_LAST_AUTO_AT, &now_ms().to_string())
                .map_err(|e| e.to_string())?;
            return Ok(json!({
                "id": Value::Null,
                "kind": kind,
                "skipped": true,
                "reason": "内容未变化",
                "contentHash": state.content_hash,
                "createdAt": state.created_at,
            }));
        }
    }
    let now = now_ms();
    let device_short: String = state
        .device_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    let device_short = if device_short.is_empty() {
        "dev".to_string()
    } else {
        device_short
    };
    let id = format!(
        "{}-{:03}-{}-{}",
        crate::cos::utc_stamp(now as u64 / 1000),
        now % 1000,
        device_short,
        kind
    );
    let prefix = format!("{PREFIX}{id}/");
    let mut total_bytes = 0u64;
    let mut uploaded: Vec<String> = Vec::new();
    for f in &files {
        let key = format!("{prefix}{}", f.key);
        if let Err(e) = client.put_object(creds, &cfg.bucket, &cfg.region, &key, &f.bytes) {
            cleanup_uploaded(client, creds, cfg, &uploaded);
            return Err(format!("上传备份文件失败（{}）：{e}", f.key));
        }
        uploaded.push(key);
        total_bytes += f.bytes.len() as u64;
    }
    let state_bytes =
        serde_json::to_vec_pretty(&state).map_err(|e| format!("序列化快照失败：{e}"))?;
    let state_mac = crate::cos::backup_state_mac(&creds.secret_key, &state_bytes);
    let sig_key = format!("{prefix}state.sig");
    if let Err(e) = client.put_object(
        creds,
        &cfg.bucket,
        &cfg.region,
        &sig_key,
        state_mac.as_bytes(),
    ) {
        cleanup_uploaded(client, creds, cfg, &uploaded);
        return Err(format!("上传快照签名失败：{e}"));
    }
    uploaded.push(sig_key);
    let state_key = format!("{prefix}state.json");
    if let Err(e) = client.put_object(creds, &cfg.bucket, &cfg.region, &state_key, &state_bytes) {
        cleanup_uploaded(client, creds, cfg, &uploaded);
        return Err(format!("上传快照失败：{e}"));
    }
    if kind == "auto" {
        core.db
            .set_meta(META_LAST_AUTO_ID, &id)
            .map_err(|e| e.to_string())?;
        core.db
            .set_meta(META_LAST_AUTO_HASH, &state.content_hash)
            .map_err(|e| e.to_string())?;
        core.db
            .set_meta(META_LAST_AUTO_AT, &now_ms().to_string())
            .map_err(|e| e.to_string())?;
    }
    Ok(json!({
        "id": id,
        "kind": kind,
        "createdAt": state.created_at,
        "deviceId": state.device_id,
        "contentHash": state.content_hash,
        "files": files.len(),
        "totalBytes": total_bytes,
        "stateBytes": state_bytes.len(),
        "warnings": state.config_warnings,
    }))
}

fn cleanup_uploaded(
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
    keys: &[String],
) {
    for key in keys {
        let _ = client.delete_object(creds, &cfg.bucket, &cfg.region, key);
    }
}

fn list_rows(
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
) -> Result<Vec<BackupRow>, String> {
    if !cfg.is_ready() {
        return Err("壳内置 COS 尚未配置".into());
    }
    let objects = client
        .list_objects(creds, &cfg.bucket, &cfg.region, PREFIX)
        .map_err(|e| format!("列出备份失败：{e}"))?;
    let mut rows = Vec::new();
    for o in objects {
        if let Some(rest) = o.key.strip_prefix(PREFIX)
            && let Some(id) = rest.strip_suffix("/state.json")
            && valid_backup_id(id)
        {
            rows.push(BackupRow {
                id: id.to_string(),
                size: o.size,
                last_modified: o.last_modified,
                kind: kind_from_id(id),
            });
        }
    }
    rows.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(rows)
}

pub fn list(
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
) -> Result<Value, String> {
    let rows = list_rows(client, creds, cfg)?;
    let backups: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.id,
                "size": r.size,
                "lastModified": r.last_modified,
                "kind": r.kind,
            })
        })
        .collect();
    Ok(json!({ "backups": backups }))
}

fn device_short_of(device_id: &str) -> String {
    let short: String = device_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    if short.is_empty() {
        "dev".to_string()
    } else {
        short
    }
}

fn device_segment_from_id(id: &str) -> Option<&str> {
    let mut it = id.rsplitn(3, '-');
    let _kind = it.next()?;
    let dev = it.next()?;
    if dev.is_empty() { None } else { Some(dev) }
}

fn id_sort_prefix(id: &str) -> &str {
    let mut it = id.rsplitn(3, '-');
    let _kind = it.next();
    let _dev = it.next();
    it.next().unwrap_or(id)
}

/// 只检查「其他设备是否已有比我更新的快照」，不自动写入本机。
///
/// 找到候选后把快照 id / 设备 / hash 写进 `backup.pending_sync`，面板提示用户预览确认；
/// 用户忽略或恢复后写 `backup.sync_last_seen`，避免反复提示。自动覆盖仍留给 restore 的确认流程。
pub fn sync_check(
    core: &Core,
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
) -> Result<Value, String> {
    let now = now_ms();
    let _ = core.db.set_meta(META_SYNC_LAST_CHECK, &now.to_string());
    let rows = list_rows(client, creds, cfg)?;
    let local_device = backup_device_id(core)?;
    let local_short = device_short_of(&local_device);
    let mut local_latest: Option<String> = None;
    let mut remote_latest: Option<String> = None;
    for row in &rows {
        let Some(dev) = device_segment_from_id(&row.id) else {
            continue;
        };
        if dev == local_short {
            if local_latest.is_none() {
                local_latest = Some(id_sort_prefix(&row.id).to_string());
            }
        } else if remote_latest.is_none() {
            remote_latest = Some(row.id.clone());
        }
    }
    let Some(remote_id) = remote_latest else {
        return Ok(json!({ "available": false, "checkedAt": now }));
    };
    if let Some(local_prefix) = &local_latest {
        if id_sort_prefix(&remote_id) <= local_prefix.as_str() {
            if let Some(p) = core
                .db
                .get_meta(META_PENDING_SYNC)
                .map_err(|e| e.to_string())?
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|p| p.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()))
            {
                if p == remote_id {
                    let _ = core.db.delete_meta(META_PENDING_SYNC);
                }
            }
            return Ok(json!({ "available": false, "checkedAt": now }));
        }
    }
    let pending = core
        .db
        .get_meta(META_PENDING_SYNC)
        .map_err(|e| e.to_string())?
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    if pending
        .as_ref()
        .and_then(|p| p.get("id"))
        .and_then(|v| v.as_str())
        == Some(remote_id.as_str())
    {
        return Ok(json!({ "available": true, "pending": pending, "checkedAt": now }));
    }
    let last_seen = core
        .db
        .get_meta(META_SYNC_LAST_SEEN)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    if last_seen == remote_id {
        return Ok(json!({ "available": false, "checkedAt": now }));
    }
    let (state, state_hash, signed) = fetch_state(client, creds, cfg, &remote_id)?;
    if state.device_id == local_device {
        return Ok(json!({ "available": false, "checkedAt": now }));
    }
    if !signed {
        return Ok(json!({
            "available": false,
            "checkedAt": now,
            "reason": "候选快照没有来源签名"
        }));
    }
    let device = if state.device.is_empty() {
        device_segment_from_id(&remote_id)
            .unwrap_or("other")
            .to_string()
    } else {
        state.device.clone()
    };
    let pending = json!({
        "id": remote_id,
        "kind": state.kind,
        "device": device,
        "createdAt": state.created_at,
        "contentHash": state.content_hash,
        "stateHash": state_hash,
        "signed": signed,
        "detectedAt": now,
    });
    core.db
        .set_meta(META_PENDING_SYNC, &pending.to_string())
        .map_err(|e| e.to_string())?;
    Ok(json!({ "available": true, "pending": pending, "checkedAt": now }))
}

pub fn ack_pending_sync(core: &Core, id: &str) -> Result<(), String> {
    if !valid_backup_id(id) {
        return Err("备份 id 不合法".into());
    }
    let pending = core
        .db
        .get_meta(META_PENDING_SYNC)
        .map_err(|e| e.to_string())?
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let matches = pending
        .as_ref()
        .and_then(|p| p.get("id"))
        .and_then(|v| v.as_str())
        .map(|p| p == id)
        .unwrap_or(false);
    if !matches {
        return Ok(());
    }
    core.db
        .set_meta(META_SYNC_LAST_SEEN, id)
        .map_err(|e| e.to_string())?;
    core.db
        .delete_meta(META_PENDING_SYNC)
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn delete(
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
    id: &str,
) -> Result<Value, String> {
    if !cfg.is_ready() {
        return Err("壳内置 COS 尚未配置".into());
    }
    if !valid_backup_id(id) {
        return Err("备份 id 不合法".into());
    }
    let prefix = format!("{PREFIX}{id}/");
    let objects = client
        .list_objects(creds, &cfg.bucket, &cfg.region, &prefix)
        .map_err(|e| format!("列出备份失败：{e}"))?;
    if objects.is_empty() {
        return Err("备份不存在".into());
    }
    let state_key = format!("{prefix}state.json");
    let mut deleted = 0usize;
    if objects.iter().any(|o| o.key == state_key) {
        client
            .delete_object(creds, &cfg.bucket, &cfg.region, &state_key)
            .map_err(|e| format!("删除快照标记失败：{e}"))?;
        deleted += 1;
    }
    for o in objects.iter().filter(|o| o.key != state_key) {
        client
            .delete_object(creds, &cfg.bucket, &cfg.region, &o.key)
            .map_err(|e| format!("删除快照对象失败（{}）：{e}", o.key))?;
        deleted += 1;
    }
    Ok(json!({ "id": id, "deletedObjects": deleted }))
}

/// 只清理超出保留份数的 `auto` 快照；手动 / 安全快照不自动删除。
pub fn prune_auto(
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
    keep: u32,
) -> Result<Value, String> {
    let rows = list_rows(client, creds, cfg)?;
    let mut groups: HashMap<String, Vec<BackupRow>> = HashMap::new();
    for row in rows.into_iter().filter(|r| r.kind == "auto") {
        let (state, _, _) = fetch_state(client, creds, cfg, &row.id)?;
        let device = if state.device_id.is_empty() {
            "unknown".to_string()
        } else {
            state.device_id
        };
        groups.entry(device).or_default().push(row);
    }
    let keep = keep.max(1) as usize;
    let mut deleted = Vec::new();
    for (_, mut group) in groups {
        group.sort_by(|a, b| b.id.cmp(&a.id));
        for row in group.into_iter().skip(keep) {
            delete(client, creds, cfg, &row.id)?;
            deleted.push(row.id);
        }
    }
    Ok(json!({ "deleted": deleted }))
}

/// 清理没有 `state.json` 的残留对象：创建中断时先传了配置文件、后传 state 失败留下的孤儿。
pub fn gc_orphans(
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
) -> Result<Value, String> {
    if !cfg.is_ready() {
        return Err("壳内置 COS 尚未配置".into());
    }
    let objects = client
        .list_objects(creds, &cfg.bucket, &cfg.region, PREFIX)
        .map_err(|e| format!("列出备份对象失败：{e}"))?;
    let mut groups: HashMap<String, Vec<crate::cos::ObjectInfo>> = HashMap::new();
    for o in objects {
        if let Some(rest) = o.key.strip_prefix(PREFIX)
            && let Some((id, _)) = rest.split_once('/')
            && valid_backup_id(id)
        {
            groups.entry(id.to_string()).or_default().push(o);
        }
    }
    let mut removed = 0usize;
    for (id, items) in groups {
        let state_key = format!("{PREFIX}{id}/state.json");
        if items.iter().any(|o| o.key == state_key) {
            continue;
        }
        // 多设备共用桶时，别把别的设备“正在上传、还没写 state.json”的组当孤儿删掉。
        // 只清理所有对象都已陈旧（24h）的组；时间读不出来的组保守跳过。
        let cutoff = now_ms() - 24 * 3600 * 1000;
        let old_enough = items.iter().all(|o| {
            cos_stamp_ms(&o.last_modified)
                .map(|ts| ts < cutoff)
                .unwrap_or(false)
        });
        if !old_enough {
            continue;
        }
        for o in items {
            client
                .delete_object(creds, &cfg.bucket, &cfg.region, &o.key)
                .map_err(|e| format!("清理残留对象失败（{}）：{e}", o.key))?;
            removed += 1;
        }
    }
    Ok(json!({ "removedObjects": removed }))
}

fn fetch_state(
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
    id: &str,
) -> Result<(State, String, bool), String> {
    if !valid_backup_id(id) {
        return Err("备份 id 不合法".into());
    }
    let key = format!("{PREFIX}{id}/state.json");
    let Some(bytes) = client
        .get_object(creds, &cfg.bucket, &cfg.region, &key)
        .map_err(|e| format!("读取备份失败：{e}"))?
    else {
        return Err("备份不存在".into());
    };
    let state: State =
        serde_json::from_slice(&bytes).map_err(|e| format!("备份内容不是合法 JSON：{e}"))?;
    if state.schema_version != SCHEMA_VERSION {
        return Err(format!(
            "备份 schema 版本 {} 与本壳支持的 {SCHEMA_VERSION} 不兼容",
            state.schema_version
        ));
    }
    let sig_key = format!("{PREFIX}{id}/state.sig");
    let signed = match client
        .get_object(creds, &cfg.bucket, &cfg.region, &sig_key)
        .map_err(|e| format!("读取备份签名失败：{e}"))?
    {
        Some(sig_bytes) => {
            let got = String::from_utf8_lossy(&sig_bytes).trim().to_string();
            let expected = crate::cos::backup_state_mac(&creds.secret_key, &bytes);
            if !got.eq_ignore_ascii_case(&expected) {
                return Err("备份签名校验失败：快照可能被改写".into());
            }
            true
        }
        None => false,
    };
    Ok((state, crate::util::sha256_hex(&bytes), signed))
}

fn has_privileged_restore(state: &State) -> bool {
    !state.perm_grants.is_empty()
        || !state.net_hosts.is_empty()
        || !state.net_types.is_empty()
        || !state.svc_secrets.is_empty()
        || !state.storage_bindings.is_empty()
        || !state.storage_overrides.is_empty()
        || !state.profiles.is_empty()
        || !state.window_prefs.is_empty()
        || !state.overlay_prefs.is_empty()
        || !state.hotkey_bindings.is_empty()
        || state.shell_config.autostart
}

fn perm_grant_restorable(app: &AppRecord, perm: &str) -> bool {
    app.declared_perms.iter().any(|p| p == perm) || crate::model::BASELINE_PERMS.contains(&perm)
}

fn profile_allows(plan: &ProfilePlan, app_id: &str, profile_id: &str) -> bool {
    plan.final_map
        .get(profile_id)
        .is_some_and(|p| p.allows(app_id))
}

fn plan_profile_restore(
    state: &State,
    local: &HashMap<String, crate::secrets::Profile>,
) -> ProfilePlan {
    let mut plan = ProfilePlan {
        final_map: local.clone(),
        ..Default::default()
    };
    let mut seen: HashSet<String> = HashSet::new();
    for p in &state.profiles {
        let id = p.id.trim().to_string();
        let mut invalid_reason: Option<String> = None;
        let (will_restore, reason, allowed_after, readable) = if id != p.id {
            let reason = "档案 id 含首尾空白，跳过".to_string();
            invalid_reason = Some(reason.clone());
            (false, reason, p.allowed_apps.clone(), false)
        } else if !crate::secrets::valid_id(&id) {
            let reason = "档案 id 非法，跳过".to_string();
            invalid_reason = Some(reason.clone());
            (false, reason, p.allowed_apps.clone(), false)
        } else if !seen.insert(id.clone()) {
            let reason = "备份内档案 id 重复，跳过".to_string();
            invalid_reason = Some(reason.clone());
            (false, reason, p.allowed_apps.clone(), false)
        } else if let Some(local_p) = local.get(&id) {
            if local_p != p {
                plan.conflicts.push(json!({
                    "id": id,
                    "local_access_target": local_p.access_target,
                    "backup_access_target": p.access_target,
                    "local_secret_target": local_p.secret_target,
                    "backup_secret_target": p.secret_target,
                    "local_allowed_apps": local_p.allowed_apps,
                    "backup_allowed_apps": p.allowed_apps,
                }));
                (
                    false,
                    "本机已有且与备份不同，保留本机".to_string(),
                    local_p.allowed_apps.clone(),
                    local_p.check_readable().is_ok(),
                )
            } else {
                (
                    false,
                    "本机已存在且一致，保留本机".to_string(),
                    local_p.allowed_apps.clone(),
                    local_p.check_readable().is_ok(),
                )
            }
        } else {
            let mut newp = p.clone();
            newp.id = id.clone();
            newp.allowed_apps.clear();
            plan.final_map.insert(id.clone(), newp.clone());
            plan.additions.push(newp);
            (
                true,
                "新增档案；allowed_apps 不自动恢复".to_string(),
                Vec::new(),
                false,
            )
        };
        if let Some(reason) = invalid_reason {
            plan.invalid.push(json!({ "id": p.id, "reason": reason }));
        }
        let mut item = serde_json::to_value(p).unwrap_or_else(|_| json!({ "id": p.id }));
        if let Some(obj) = item.as_object_mut() {
            obj.insert("willRestore".into(), json!(will_restore));
            obj.insert("reason".into(), json!(reason));
            obj.insert("allowed_apps_after_restore".into(), json!(allowed_after));
            obj.insert("readable".into(), json!(readable));
        }
        plan.items.push(item);
    }
    plan
}

/// 恢复前给面板的差异 / 预览。不写任何东西。
pub fn preview(
    core: &Core,
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
    id: &str,
    running: &HashSet<String>,
) -> Result<Value, String> {
    let (state, state_hash, signed) = fetch_state(client, creds, cfg, id)?;
    let local: HashMap<String, AppRecord> = core
        .db
        .list_apps()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|a| (a.app_id.clone(), a))
        .collect();
    let local_profiles: HashMap<String, crate::secrets::Profile> =
        crate::secrets::Profiles::new(&core.data_root.root)
            .load()
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();
    let connection_ids: HashSet<String> = crate::cos::ConfigStore::new(&core.data_root.root)
        .load()
        .connections
        .into_iter()
        .map(|c| c.id)
        .collect();
    let missing_apps: Vec<Value> = state
        .apps
        .iter()
        .filter(|a| !local.contains_key(&a.app_id))
        .map(|a| json!({ "app_id": a.app_id, "name": a.name }))
        .collect();
    let local_plugins = plugin_inventory(core);
    let (missing_plugins, plugin_version_diffs) = missing_plugin_info(&state, &local_plugins);
    let profile_plan = plan_profile_restore(&state, &local_profiles);
    let missing_profiles: Vec<String> = profile_plan
        .additions
        .iter()
        .map(|p| p.id.clone())
        .collect();
    let perm_grant_items: Vec<Value> = state
        .perm_grants
        .iter()
        .map(|(app_id, perm)| {
            let app = local.get(app_id);
            let ok = app.is_some_and(|a| perm_grant_restorable(a, perm));
            let reason = if app.is_none() {
                "App 未安装"
            } else if !ok {
                "manifest 未声明且非基线权限"
            } else {
                ""
            };
            json!({
                "app_id": app_id,
                "perm": perm,
                "willRestore": ok,
                "reason": reason,
            })
        })
        .collect();
    let net_host_items: Vec<Value> = state
        .net_hosts
        .iter()
        .map(|h| {
            let ok = local.contains_key(&h.app_id);
            json!({
                "app_id": h.app_id,
                "host": h.host,
                "port": h.port,
                "scheme": h.scheme,
                "approved_at": h.approved_at,
                "willRestore": ok,
                "reason": if ok { "" } else { "App 未安装" },
            })
        })
        .collect();
    let net_type_items: Vec<Value> = state
        .net_types
        .iter()
        .map(|t| {
            let ok = local.contains_key(&t.app_id);
            json!({
                "app_id": t.app_id,
                "kind": t.kind,
                "approved_at": t.approved_at,
                "willRestore": ok,
                "reason": if ok { "" } else { "App 未安装" },
            })
        })
        .collect();
    let svc_secret_items: Vec<Value> = state
        .svc_secrets
        .iter()
        .map(|(app_id, purpose, profile_id)| {
            let app_ok = local.contains_key(app_id);
            let allowed = profile_allows(&profile_plan, app_id, profile_id);
            let ok = app_ok && allowed;
            let reason = if !app_ok {
                "App 未安装"
            } else if !allowed {
                "档案不存在、未授权或新档案 allowed_apps 不恢复"
            } else {
                ""
            };
            json!({
                "app_id": app_id,
                "purpose": purpose,
                "profile_id": profile_id,
                "willRestore": ok,
                "reason": reason,
            })
        })
        .collect();
    let storage_binding_items: Vec<Value> = state
        .storage_bindings
        .iter()
        .map(|b| {
            let app_ok = local.contains_key(&b.app_id);
            let allowed = profile_allows(&profile_plan, &b.app_id, &b.profile_id);
            let ok = app_ok && allowed;
            let reason = if !app_ok {
                "App 未安装"
            } else if !allowed {
                "档案不存在、未授权或新档案 allowed_apps 不恢复"
            } else {
                ""
            };
            json!({
                "app_id": b.app_id,
                "profile_id": b.profile_id,
                "bucket": b.bucket,
                "region": b.region,
                "enabled": b.enabled,
                "updated_at": b.updated_at,
                "willRestore": ok,
                "reason": reason,
            })
        })
        .collect();
    let storage_override_items: Vec<Value> = state
        .storage_overrides
        .iter()
        .map(|o| {
            let app_ok = local.contains_key(&o.app_id);
            let conn_ok = connection_ids.contains(&o.connection_id);
            let ok = app_ok && conn_ok;
            let reason = if !app_ok {
                "App 未安装"
            } else if !conn_ok {
                "壳里没有这个 COS 连接"
            } else {
                ""
            };
            json!({
                "app_id": o.app_id,
                "connection_id": o.connection_id,
                "enabled": o.enabled,
                "willRestore": ok,
                "reason": reason,
            })
        })
        .collect();
    let window_pref_items: Vec<Value> = state
        .window_prefs
        .iter()
        .map(|p| {
            let ok = local.contains_key(&p.app_id);
            json!({
                "app_id": p.app_id,
                "width": p.width,
                "height": p.height,
                "topmost": p.topmost,
                "frameless": p.frameless,
                "willRestore": ok,
                "reason": if ok { "" } else { "App 未安装" },
            })
        })
        .collect();
    let overlay_pref_items: Vec<Value> = state
        .overlay_prefs
        .iter()
        .map(|p| {
            let ok = local.contains_key(&p.app_id);
            json!({
                "app_id": p.app_id,
                "name": p.name,
                "width": p.width,
                "height": p.height,
                "topmost": p.topmost,
                "visible": p.visible,
                "willRestore": ok,
                "reason": if ok { "" } else { "App 未安装" },
            })
        })
        .collect();
    let hotkey_items: Vec<Value> = state
        .hotkey_bindings
        .iter()
        .map(|h| {
            let ok = local.contains_key(&h.app_id);
            json!({
                "app_id": h.app_id,
                "accelerator": h.accelerator,
                "action": h.action,
                "enabled": h.enabled,
                "willRestore": ok,
                "reason": if ok { "" } else { "App 未安装" },
            })
        })
        .collect();
    let plugin_data_items: Vec<Value> = state
        .plugin_data
        .iter()
        .map(|d| {
            let bytes: u64 = d.files.iter().map(|f| f.size).sum();
            json!({
                "app_id": d.app_id,
                "plugin_id": d.plugin_id,
                "mode": d.mode,
                "files": d.files.len(),
                "bytes": bytes,
                "appInstalled": local.contains_key(&d.app_id),
                "willRestore": true,
            })
        })
        .collect();
    let svc_approval_items: Vec<Value> = state
        .svc_approvals
        .iter()
        .map(|(app_id, service_id, spec_hash)| {
            json!({
                "app_id": app_id,
                "service_id": service_id,
                "spec_hash": spec_hash,
                "willRestore": false,
            })
        })
        .collect();
    let running_config_apps: Vec<String> = state
        .config_files
        .iter()
        .filter(|f| running.contains(&f.app_id))
        .map(|f| f.app_id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let running_apps: Vec<String> = state_app_ids(&state)
        .into_iter()
        .filter(|app_id| running.contains(app_id))
        .collect();
    Ok(json!({
        "id": id,
        "kind": state.kind,
        "stateHash": state_hash,
        "signed": signed,
        "signatureLegacy": !signed && unsigned_allowed_as_legacy(&state),
        "createdAt": state.created_at,
        "shellVersion": state.shell_version,
        "device": state.device,
        "apps": state.apps.len(),
        "missingApps": missing_apps,
        "missingPlugins": missing_plugins,
        "pluginVersionDiffs": plugin_version_diffs,
        "missingProfiles": missing_profiles,
        "profileConflicts": profile_plan.conflicts,
        "profileInvalid": profile_plan.invalid,
        "profileItems": profile_plan.items,
        "profileAllowedAppsRestored": false,
        "permGrants": state.perm_grants.len(),
        "permGrantItems": perm_grant_items,
        "windowPrefs": state.window_prefs.len(),
        "windowPrefItems": window_pref_items,
        "overlayPrefs": state.overlay_prefs.len(),
        "overlayPrefItems": overlay_pref_items,
        "hotkeys": state.hotkey_bindings.len(),
        "hotkeyItems": hotkey_items,
        "pluginDataItems": plugin_data_items,
        "netHosts": state.net_hosts.len(),
        "netHostItems": net_host_items,
        "netTypes": state.net_types.len(),
        "netTypeItems": net_type_items,
        "svcSecrets": state.svc_secrets.len(),
        "svcSecretItems": svc_secret_items,
        "svcApprovals": state.svc_approvals.len(),
        "svcApprovalItems": svc_approval_items,
        "svcApprovalsRestorable": false,
        "storageBindings": state.storage_bindings.len(),
        "storageBindingItems": storage_binding_items,
        "storageOverrides": state.storage_overrides.len(),
        "storageOverrideItems": storage_override_items,
        "profiles": state.profiles.len(),
        "plugins": state.plugins.len(),
        "builtinConfigs": state.builtin_configs,
        "configFiles": state.config_files,
        "configWarnings": state.config_warnings,
        "shellConfig": &state.shell_config,
        "runningConfigApps": running_config_apps,
        "runningApps": running_apps,
        "requiresPrivilegeAck": has_privileged_restore(&state),
        "note": "恢复会把配置写入 App 数据目录（即使 App 尚未安装）；插件数据仅在插件声明 backup.data 且匹配快照类型时进入备份/恢复；元数据只对已安装应用生效；凭据值不会恢复，换机后需重新登记；服务批准不会自动恢复，需重新确认；壳内置插件连接配置只记录、不自动恢复；插件包不备份，L1 插件随 App 发版，由 App 自己负责。",
    }))
}

fn validate_restore_state(
    state: &State,
    running: &HashSet<String>,
    acknowledge_privileges: bool,
) -> Result<(), String> {
    let running_targets: Vec<String> = state_app_ids(state)
        .into_iter()
        .filter(|app_id| running.contains(app_id))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if !running_targets.is_empty() {
        return Err(format!(
            "请先退出这些应用再恢复：{}",
            running_targets.join("、")
        ));
    }
    if has_privileged_restore(state) && !acknowledge_privileges {
        return Err(
            "恢复包含权限/网络授权/凭据引用/凭据档案/窗口偏好等项，请先查看备份预览并确认后再恢复"
                .into(),
        );
    }
    Ok(())
}

/// 恢复前的低副作用校验：确认预览哈希、确认授权、检查运行中的 App。
pub fn preflight_restore(
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
    id: &str,
    running: &HashSet<String>,
    expected_state_hash: &str,
    acknowledge_privileges: bool,
    allow_unsigned: bool,
) -> Result<(), String> {
    let (state, state_hash, signed) = fetch_state(client, creds, cfg, id)?;
    if state_hash != expected_state_hash {
        return Err("备份内容在预览后发生变化，请重新预览后再恢复".into());
    }
    if !signed {
        if !allow_unsigned {
            return Err("备份没有来源签名（旧快照）；请在确认来源可信后重新预览并明确允许".into());
        }
        if !unsigned_allowed_as_legacy(&state) {
            return Err("备份缺少来源签名但带有新格式字段，拒绝恢复".into());
        }
    }
    validate_restore_state(&state, running, acknowledge_privileges)
}

/// 应用快照。`running` 里的 App 如果还有配置要恢复，会直接拒绝，避免写回被覆盖。
pub fn restore(
    core: &Core,
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
    id: &str,
    running: &HashSet<String>,
    expected_state_hash: &str,
    acknowledge_privileges: bool,
    allow_unsigned: bool,
) -> Result<Value, String> {
    let (state, state_hash, signed) = fetch_state(client, creds, cfg, id)?;
    if state_hash != expected_state_hash {
        return Err("备份内容在预览后发生变化，请重新预览后再恢复".into());
    }
    if !signed {
        if !allow_unsigned {
            return Err("备份没有来源签名（旧快照）；请在确认来源可信后重新预览并明确允许".into());
        }
        if !unsigned_allowed_as_legacy(&state) {
            return Err("备份缺少来源签名但带有新格式字段，拒绝恢复".into());
        }
    }
    let local: HashMap<String, AppRecord> = core
        .db
        .list_apps()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|a| (a.app_id.clone(), a))
        .collect();
    validate_restore_state(&state, running, acknowledge_privileges)?;

    let backup_app_ids: HashSet<String> = state.apps.iter().map(|a| a.app_id.clone()).collect();
    let db = &core.db;
    let mut warnings: Vec<String> = Vec::new();
    let mut missing_apps: HashSet<String> = state
        .apps
        .iter()
        .filter(|a| !local.contains_key(&a.app_id))
        .map(|a| a.app_id.clone())
        .collect();
    let local_plugins = plugin_inventory(core);
    let (missing_plugins, plugin_version_diffs) = missing_plugin_info(&state, &local_plugins);
    for p in &missing_plugins {
        warnings.push(format!(
            "缺少插件 {}（scope={}，app_id={}），不会自动安装；请按需重装或更新应用",
            p["id"].as_str().unwrap_or("?"),
            p["scope"].as_str().unwrap_or("?"),
            p["app_id"].as_str().unwrap_or("-")
        ));
    }
    for d in &plugin_version_diffs {
        warnings.push(format!(
            "插件 {} 的备份版本 {} 与本机 {} 不一致，未自动安装或切换",
            d["id"].as_str().unwrap_or("?"),
            d["backupVersion"].as_str().unwrap_or("?"),
            d["localVersion"].as_str().unwrap_or("?")
        ));
    }
    let mut perms = 0usize;
    for (app_id, perm) in &state.perm_grants {
        let Some(app) = local.get(app_id) else {
            missing_apps.insert(app_id.clone());
            continue;
        };
        if perm_grant_restorable(app, perm) {
            db.set_perm(app_id, perm, true).map_err(|e| e.to_string())?;
            perms += 1;
        } else {
            warnings.push(format!("{app_id} 的 manifest 不再声明权限 {perm}，未恢复"));
        }
    }
    let mut prefs = 0usize;
    for p in &state.window_prefs {
        if local.contains_key(&p.app_id) {
            db.save_pref(p).map_err(|e| e.to_string())?;
            prefs += 1;
        }
    }
    let mut overlays = 0usize;
    for p in &state.overlay_prefs {
        if local.contains_key(&p.app_id) {
            db.save_overlay_pref(p).map_err(|e| e.to_string())?;
            overlays += 1;
        }
    }
    let mut hotkeys = 0usize;
    for h in &state.hotkey_bindings {
        if !local.contains_key(&h.app_id) {
            continue;
        }
        match db.get_hotkey(&h.binding_id).map_err(|e| e.to_string())? {
            Some(_) => {
                db.set_hotkey_enabled(&h.binding_id, h.enabled)
                    .map_err(|e| e.to_string())?;
                hotkeys += 1;
            }
            None => match db.insert_hotkey(h) {
                Ok(()) => hotkeys += 1,
                Err(e) => warnings.push(format!("快捷键 {} 未恢复：{e}", h.binding_id)),
            },
        }
    }
    let mut hosts = 0usize;
    for h in &state.net_hosts {
        if local.contains_key(&h.app_id) {
            db.upsert_net_host(h).map_err(|e| e.to_string())?;
            hosts += 1;
        }
    }
    let mut types = 0usize;
    for t in &state.net_types {
        if local.contains_key(&t.app_id) {
            db.upsert_net_type(&t.app_id, &t.kind)
                .map_err(|e| e.to_string())?;
            types += 1;
        }
    }
    let profiles_store = crate::secrets::Profiles::new(&core.data_root.root);
    let local_profiles: HashMap<String, crate::secrets::Profile> = profiles_store
        .load()
        .into_iter()
        .map(|p| (p.id.clone(), p))
        .collect();
    let profile_plan = plan_profile_restore(&state, &local_profiles);
    for c in &profile_plan.conflicts {
        warnings.push(format!(
            "凭据档案 {} 本机已存在且与备份不同，保留本机",
            c["id"].as_str().unwrap_or("?")
        ));
    }
    for i in &profile_plan.invalid {
        warnings.push(format!(
            "凭据档案 {} 未恢复：{}",
            i["id"].as_str().unwrap_or("?"),
            i["reason"].as_str().unwrap_or("")
        ));
    }
    let mut profiles = 0usize;
    let mut profiles_map = profile_plan.final_map;
    for p in &profile_plan.additions {
        match profiles_store.upsert(p.clone()) {
            Ok(()) => profiles += 1,
            Err(e) => {
                profiles_map.remove(&p.id);
                warnings.push(format!("恢复凭据档案 {} 失败：{e}", p.id));
            }
        }
    }
    if profiles > 0 {
        warnings.push(format!(
            "新增了 {profiles} 个凭据档案；allowed_apps 未恢复，需在面板重新授权"
        ));
    }
    let mut secrets = 0usize;
    for (app_id, purpose, profile_id) in &state.svc_secrets {
        if !local.contains_key(app_id) {
            continue;
        }
        match profiles_map.get(profile_id) {
            Some(p) if p.allows(app_id) => {
                db.upsert_svc_secret(app_id, purpose, profile_id)
                    .map_err(|e| e.to_string())?;
                secrets += 1;
            }
            Some(_) => warnings.push(format!(
                "{app_id} 的凭据引用 {purpose} 指向未授权档案 {profile_id}，未恢复"
            )),
            None => warnings.push(format!(
                "{app_id} 的凭据引用 {purpose} 指向不存在的档案 {profile_id}，未恢复"
            )),
        }
    }
    let mut bindings = 0usize;
    for b in &state.storage_bindings {
        if !local.contains_key(&b.app_id) {
            continue;
        }
        match profiles_map.get(&b.profile_id) {
            Some(p) if p.allows(&b.app_id) => {
                db.upsert_storage_binding(b).map_err(|e| e.to_string())?;
                bindings += 1;
            }
            Some(_) => warnings.push(format!(
                "{} 的存储绑定指向未授权档案 {}，未恢复",
                b.app_id, b.profile_id
            )),
            None => warnings.push(format!(
                "{} 的存储绑定指向不存在的档案 {}，未恢复",
                b.app_id, b.profile_id
            )),
        }
    }
    let current_connection_ids: HashSet<String> =
        crate::cos::ConfigStore::new(&core.data_root.root)
            .load()
            .connections
            .into_iter()
            .map(|c| c.id)
            .collect();
    let mut overrides = 0usize;
    for o in &state.storage_overrides {
        if !local.contains_key(&o.app_id) {
            continue;
        }
        if !current_connection_ids.contains(&o.connection_id) {
            warnings.push(format!(
                "{} 的存储覆盖指向当前壳里不存在的 COS 连接 {}，未恢复",
                o.app_id, o.connection_id
            ));
            continue;
        }
        db.upsert_storage_override(o).map_err(|e| e.to_string())?;
        overrides += 1;
    }
    let approvals_skipped = state.svc_approvals.len();
    if approvals_skipped > 0 {
        warnings.push(format!(
            "备份里的 {approvals_skipped} 条服务批准未自动恢复，需要在应用内重新确认"
        ));
    }
    let mut shell = crate::paths::load_config();
    shell.panel = state.shell_config.panel.sanitized();
    shell.autostart = state.shell_config.autostart;
    crate::paths::save_config(&shell).map_err(|e| format!("保存壳设置失败：{e}"))?;

    let plugin_data_files =
        restore_plugin_data(core, client, creds, cfg, id, &state, &mut warnings)?;
    let mut configs = 0usize;
    let mut preseeded: HashSet<String> = HashSet::new();
    for f in &state.config_files {
        if !valid_app_id(&f.app_id) || !backup_app_ids.contains(&f.app_id) {
            warnings.push(format!("跳过未知 App 的配置：{} / {}", f.app_id, f.rel));
            continue;
        }
        if f.rel != APP_CONFIG_FILE {
            warnings.push(format!("{}：不是标准配置路径 {}", f.app_id, f.rel));
            continue;
        }
        let app_name = local
            .get(&f.app_id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| f.app_id.clone());
        let key = format!("{PREFIX}{id}/apps/{}/config/{}", f.app_id, f.rel);
        let Some(bytes) = client
            .get_object(creds, &cfg.bucket, &cfg.region, &key)
            .map_err(|e| format!("读取配置 {} 失败：{e}", f.rel))?
        else {
            warnings.push(format!("{}：备份里缺 {}", app_name, f.rel));
            continue;
        };
        if bytes.len() as u64 != f.size
            || !crate::util::sha256_hex(&bytes).eq_ignore_ascii_case(&f.sha256)
        {
            warnings.push(format!(
                "{}：{} 的 sha256/大小不一致，跳过",
                app_name, f.rel
            ));
            continue;
        }
        if bytes.len() as u64 > MAX_APP_CONFIG_BYTES {
            warnings.push(format!("{}：{} 超过 1 MiB，跳过", app_name, f.rel));
            continue;
        }
        let app_root = core.data_root.app_data_dir(&f.app_id);
        let bytes = match sanitize_app_config(&app_root, &core.data_root.root, &bytes) {
            Ok((b, removed)) => {
                if removed > 0 {
                    warnings.push(format!(
                        "{}：备份里的 {} 还有 {removed} 个敏感字段，已剥离",
                        app_name, f.rel
                    ));
                }
                b
            }
            Err(e) => {
                warnings.push(format!("{}：{} 跳过（{e}）", app_name, f.rel));
                continue;
            }
        };
        match restore_app_config(&app_root, &bytes) {
            Ok(()) => {
                configs += 1;
                if !local.contains_key(&f.app_id) {
                    preseeded.insert(f.app_id.clone());
                }
            }
            Err(e) => warnings.push(format!("{}：写 {} 失败：{e}", app_name, f.rel)),
        }
    }
    if !missing_apps.is_empty() {
        warnings.push(format!(
            "{} 个未安装 App 的权限/网络/窗口/凭据引用等元数据未恢复；仅预置了 config.json 与声明过的插件数据",
            missing_apps.len()
        ));
    }

    Ok(json!({
        "id": id,
        "permissions": perms,
        "windowPrefs": prefs,
        "overlayPrefs": overlays,
        "hotkeys": hotkeys,
        "netHosts": hosts,
        "netTypes": types,
        "svcSecrets": secrets,
        "svcApprovals": 0,
        "svcApprovalsSkipped": approvals_skipped,
        "storageBindings": bindings,
        "storageOverrides": overrides,
        "profiles": profiles,
        "builtinConfigsNotRestored": state.builtin_configs.iter().map(|b| b.id.clone()).collect::<Vec<_>>(),
        "configFiles": configs,
        "pluginDataFiles": plugin_data_files,
        "preseededApps": preseeded.into_iter().collect::<Vec<_>>(),
        "missingApps": missing_apps.into_iter().collect::<Vec<_>>(),
        "missingPlugins": missing_plugins,
        "pluginVersionDiffs": plugin_version_diffs,
        "warnings": warnings,
        "note": "凭据值未恢复；目录授权需重新选择；缺失 App 未安装，但配置已预置到数据目录；服务批准未自动恢复，需要重新确认；壳设置下次启动生效；壳内置插件连接配置未自动恢复。",
    }))
}

/// 恢复声明过的插件数据（`plugin-data/<id>/`）。先完整下载并校验整组，再写盘，避免半组数据。
fn restore_plugin_data(
    core: &Core,
    client: &crate::cos::Client,
    creds: &crate::cos::Creds,
    cfg: &crate::cos::Config,
    id: &str,
    state: &State,
    warnings: &mut Vec<String>,
) -> Result<usize, String> {
    let mut restored = 0usize;
    let mut total_bytes = 0u64;
    for entry in &state.plugin_data {
        if !valid_app_id(&entry.app_id)
            || !crate::pkg::valid_id(&entry.plugin_id)
            || !matches!(entry.mode.as_str(), "manual" | "auto")
        {
            warnings.push(format!(
                "插件数据 {}/{} 元数据不合法，未恢复",
                entry.app_id, entry.plugin_id
            ));
            continue;
        }
        if entry.files.len() > MAX_PLUGIN_DATA_FILES {
            warnings.push(format!(
                "插件数据 {}/{} 文件数超过上限，未恢复",
                entry.app_id, entry.plugin_id
            ));
            continue;
        }
        let label = format!("插件数据 {}/{}", entry.app_id, entry.plugin_id);
        let mut entry_bytes = 0u64;
        let mut payload: Vec<(String, Vec<u8>)> = Vec::new();
        let mut ok = true;
        for f in &entry.files {
            let Ok(rel) = crate::util::normalize_rel_path(&f.rel) else {
                warnings.push(format!("{label}/{} 路径不合法，整组未恢复", f.rel));
                ok = false;
                break;
            };
            if f.size > MAX_PLUGIN_DATA_FILE_BYTES {
                warnings.push(format!("{label}/{rel} 超过单文件上限，整组未恢复"));
                ok = false;
                break;
            }
            entry_bytes += f.size;
            if entry_bytes > MAX_PLUGIN_DATA_BYTES
                || total_bytes + entry_bytes > MAX_PLUGIN_DATA_TOTAL_BYTES
            {
                warnings.push(format!("{label} 超过数据上限，整组未恢复"));
                ok = false;
                break;
            }
            let key = format!(
                "{PREFIX}{id}/apps/{}/plugin-data/{}/{}",
                entry.app_id, entry.plugin_id, rel
            );
            let Some(bytes) = client
                .get_object(creds, &cfg.bucket, &cfg.region, &key)
                .map_err(|e| format!("读取{label}/{rel}失败：{e}"))?
            else {
                warnings.push(format!("{label}/{rel} 在备份里缺失，整组未恢复"));
                ok = false;
                break;
            };
            if bytes.len() as u64 != f.size
                || !crate::util::sha256_hex(&bytes).eq_ignore_ascii_case(&f.sha256)
            {
                warnings.push(format!("{label}/{rel} 的 sha256/大小不一致，整组未恢复"));
                ok = false;
                break;
            }
            payload.push((rel, bytes));
        }
        if !ok {
            continue;
        }
        let data_root = core
            .data_root
            .app_data_dir(&entry.app_id)
            .join(PLUGIN_DATA_DIR)
            .join(&entry.plugin_id);
        if let Err(e) = std::fs::create_dir_all(&data_root) {
            warnings.push(format!("{label} 创建目录失败：{e}"));
            continue;
        }
        let Ok(root_real) = data_root.canonicalize() else {
            warnings.push(format!("{label} 目录无法解析，未恢复"));
            continue;
        };
        for (rel, bytes) in payload {
            let target = data_root.join(&rel);
            if let Some(parent) = target.parent() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    warnings.push(format!("{label}/{rel} 创建目录失败：{e}"));
                    continue;
                }
                let Ok(parent_real) = parent.canonicalize() else {
                    warnings.push(format!("{label}/{rel} 父目录无法解析，跳过"));
                    continue;
                };
                if !parent_real.starts_with(&root_real) {
                    warnings.push(format!("{label}/{rel} 越出插件数据目录，跳过"));
                    continue;
                }
            }
            if let Ok(meta) = std::fs::symlink_metadata(&target) {
                if !meta.is_file() {
                    warnings.push(format!("{label}/{rel} 目标不是普通文件，跳过"));
                    continue;
                }
            }
            if let Err(e) = std::fs::write(&target, &bytes) {
                warnings.push(format!("{label}/{rel} 写入失败：{e}"));
                continue;
            }
            restored += 1;
        }
        let marker = data_root.join(PLUGIN_DATA_DECL);
        let marker_json =
            serde_json::to_vec_pretty(&json!({ "data": entry.mode })).map_err(|e| e.to_string())?;
        if let Ok(meta) = std::fs::symlink_metadata(&marker) {
            if !meta.is_file() {
                warnings.push(format!(
                    "{label}/{PLUGIN_DATA_DECL} 目标不是普通文件，未写声明"
                ));
            } else if let Err(e) = std::fs::write(&marker, marker_json) {
                warnings.push(format!("{label}/{PLUGIN_DATA_DECL} 写入失败：{e}"));
            }
        } else if let Err(e) = std::fs::write(&marker, marker_json) {
            warnings.push(format!("{label}/{PLUGIN_DATA_DECL} 写入失败：{e}"));
        }
        total_bytes += entry_bytes;
    }
    Ok(restored)
}

/// 把备份里的标准 `config.json` 合并进 App 数据目录：保留本地已有的凭据字段，只覆盖
/// 备份里有的非敏感字段；本地文件不存在时写入备份内容（不含敏感字段）。
fn restore_app_config(root: &Path, backup: &[u8]) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| format!("创建 App 数据目录失败：{e}"))?;
    let path = root.join(APP_CONFIG_FILE);
    if let Ok(meta) = std::fs::symlink_metadata(&path) {
        if !meta.is_file() {
            return Err("目标不是普通文件".into());
        }
        let current = std::fs::read(&path).map_err(|e| format!("读取当前配置失败：{e}"))?;
        let merged = merge_json_config(Some(&current), backup)?;
        if merged.len() as u64 > MAX_APP_CONFIG_BYTES {
            return Err("合并后的配置超过 1 MiB".into());
        }
        let mut bak = path.as_os_str().to_os_string();
        bak.push(".bak");
        std::fs::copy(&path, PathBuf::from(bak)).map_err(|e| format!("备份当前文件失败：{e}"))?;
        return write_atomic(root, &path, &merged);
    }
    if backup.len() as u64 > MAX_APP_CONFIG_BYTES {
        return Err("配置超过 1 MiB".into());
    }
    write_atomic(root, &path, backup)
}

fn write_atomic(parent: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = parent.join(format!(
        "{}.restore-{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("config"),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes).map_err(|e| format!("写临时文件失败：{e}"))?;
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| format!("替换配置失败：{e}"))?;
    }
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换配置失败：{e}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Core;
    use crate::paths::DataRoot;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TEST_DIR: AtomicUsize = AtomicUsize::new(0);

    fn setup() -> (Core, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "xshell-backup-test-{}-{}",
            std::process::id(),
            NEXT_TEST_DIR.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let core = Core::new(DataRoot::new(root.clone())).unwrap();
        (core, root)
    }

    #[test]
    fn config_files_state_contains_metadata_only() {
        let (core, _root) = setup();
        let (state, files) = build_state(&core, "manual").unwrap();
        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains("\"apps\""));
        assert!(files.is_empty());
        assert!(!json.contains("AKID"));
    }

    #[test]
    fn backup_state_scales_to_1000_apps() {
        let (core, root) = setup();
        for i in 0..1000 {
            let app_id = format!("{i:016x}");
            core.db
                .insert_app(&crate::model::AppRecord {
                    app_id: app_id.clone(),
                    origin: format!("https://{i}.example.test"),
                    start_url: format!("https://{i}.example.test/"),
                    name: format!("合成应用 {i}"),
                    short_name: None,
                    icon_path: None,
                    manifest_snapshot: "{}".into(),
                    manifest_hash: "h".into(),
                    declared_perms: Vec::new(),
                    declared_hosts: Vec::new(),
                    created_at: i,
                })
                .unwrap();
            if i % 10 == 0 {
                core.db
                    .upsert_storage_override(&crate::model::StorageOverride {
                        app_id,
                        connection_id: "cos-base".into(),
                        enabled: true,
                        updated_at: 0,
                    })
                    .unwrap();
            }
        }
        let (state, files) = build_state(&core, "manual").unwrap();
        assert_eq!(state.apps.len(), 1000);
        assert_eq!(state.storage_overrides.len(), 100);
        assert!(state.content_hash.len() >= 32);
        assert!(state.config_files.is_empty());
        assert!(files.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn valid_backup_id_shape() {
        assert!(valid_backup_id("20261216T071500Z-123"));
        assert!(!valid_backup_id("../x"));
        assert!(!valid_backup_id("a/b"));
        assert!(!valid_backup_id(""));
    }

    #[test]
    fn fixed_config_file_is_the_only_backup_source() {
        let (core, root) = setup();
        let app_id = "0123456789abcdef";
        let app = crate::model::AppRecord {
            app_id: app_id.into(),
            origin: "https://example.test".into(),
            start_url: "https://example.test/".into(),
            name: "Test App".into(),
            short_name: None,
            icon_path: None,
            manifest_snapshot: "{}".into(),
            manifest_hash: "0".into(),
            declared_perms: Vec::new(),
            declared_hosts: Vec::new(),
            created_at: 0,
        };
        core.db.insert_app(&app).unwrap();
        let data = core.data_root.app_data_dir(app_id);
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join(APP_CONFIG_FILE),
            br#"{"schemaVersion":1,"theme":{"mode":"dark"},"app":{"password":"secret","keep":1}}"#,
        )
        .unwrap();
        std::fs::write(data.join("settings.json"), br#"{"legacy":true}"#).unwrap();
        let (state, files) = build_state(&core, "manual").unwrap();
        assert_eq!(state.config_files.len(), 1);
        assert_eq!(state.config_files[0].rel, APP_CONFIG_FILE);
        assert_eq!(files.len(), 1);
        let v: Value = serde_json::from_slice(&files[0].bytes).unwrap();
        assert!(v["app"].get("password").is_none());
        assert_eq!(v["app"]["keep"], 1);
        assert!(
            state
                .config_warnings
                .iter()
                .any(|w| w.contains("1 个敏感字段"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sanitizes_secret_fields_before_upload() {
        let cfg = br#"{
          "theme":"dark",
          "password":"s3cr3t",
          "remote":{"webdav":{"pass":"x","user":"u"},
                    "cos":{"secretId":"a","secretKey":"b"},
                    "enc":{"passphrase":"p","enabled":true}},
          "keep":{"a":1}
        }"#;
        let (out, removed) = sanitize_json_config(cfg).unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(removed, 5);
        assert!(v.get("password").is_none());
        assert!(v["remote"]["webdav"].get("pass").is_none());
        assert!(v["remote"]["webdav"].get("user").is_some());
        assert!(v["remote"]["cos"].get("secretId").is_none());
        assert!(v["remote"]["cos"].get("secretKey").is_none());
        assert!(v["remote"]["enc"].get("passphrase").is_none());
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["keep"]["a"], 1);
    }

    #[test]
    fn merge_restore_keeps_local_secrets() {
        let local =
            br#"{"theme":"light","remote":{"webdav":{"pass":"local-secret"}},"localOnly":1}"#;
        let backup = br#"{"theme":"dark","remote":{"webdav":{"user":"u"}},"new":2}"#;
        let merged = merge_json_config(Some(local), backup).unwrap();
        let v: Value = serde_json::from_slice(&merged).unwrap();
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["remote"]["webdav"]["user"], "u");
        assert_eq!(v["remote"]["webdav"]["pass"], "local-secret");
        assert_eq!(v["localOnly"], 1);
        assert_eq!(v["new"], 2);
    }

    #[test]
    fn restore_app_config_writes_fixed_file_and_merges_local() {
        let root = std::env::temp_dir().join(format!("xshell-backup-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        restore_app_config(&root, br#"{"theme":{"mode":"dark"},"app":{"keep":1}}"#).unwrap();
        let path = root.join(APP_CONFIG_FILE);
        assert!(path.is_file());
        std::fs::write(
            &path,
            br#"{"theme":{"mode":"light"},"app":{"keep":0,"secret":"local"}}"#,
        )
        .unwrap();
        restore_app_config(&root, br#"{"theme":{"mode":"dark"},"app":{"keep":1}}"#).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(v["theme"]["mode"], "dark");
        assert_eq!(v["app"]["keep"], 1);
        assert_eq!(v["app"]["secret"], "local");
        assert!(root.join("config.json.bak").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn app_config_standard_assets_are_valid_json() {
        let template: Value =
            serde_json::from_str(include_str!("../assets/app-config.template.json")).unwrap();
        assert_eq!(template["schemaVersion"], 1);
        assert_eq!(template["theme"]["mode"], "dark");
        assert!(template["theme"]["skin"].is_string());
        let _: Value =
            serde_json::from_str(include_str!("../assets/app-config.schema.json")).unwrap();
        let plugin: Value =
            serde_json::from_str(include_str!("../assets/plugin-config.template.json")).unwrap();
        assert_eq!(plugin["enabled"], false);
        assert!(plugin["config"].is_object());
    }

    #[test]
    fn builtin_cos_config_is_recorded() {
        let (core, _root) = setup();
        let cfg = crate::cos::Config {
            enabled: true,
            profile_id: "cos-main".into(),
            bucket: "examplebucket-1250000000".into(),
            region: "ap-guangzhou".into(),
            ..Default::default()
        };
        crate::cos::ConfigStore::new(&core.data_root.root)
            .save(&cfg)
            .unwrap();
        let (state, _files) = build_state(&core, "manual").unwrap();
        assert_eq!(state.builtin_configs.len(), 1);
        assert_eq!(state.builtin_configs[0].id, "cos");
        let v = &state.builtin_configs[0].config;
        assert_eq!(v["enabled"], true);
        assert_eq!(v["profile_id"], "cos-main");
        assert_eq!(v["bucket"], "examplebucket-1250000000");
    }

    #[test]
    fn old_state_without_builtin_configs_still_parses() {
        let (core, _root) = setup();
        let (state, _files) = build_state(&core, "manual").unwrap();
        let mut json = serde_json::to_value(&state).unwrap();
        json.as_object_mut().unwrap().remove("builtin_configs");
        let old: State = serde_json::from_value(json).unwrap();
        assert!(old.builtin_configs.is_empty());
        assert!(old.config_files.is_empty());
    }

    #[test]
    fn sensitive_key_patterns_cover_compound_names() {
        for key in [
            "db_pwd",
            "smtp_pass",
            "session",
            "auth",
            "key",
            "apiKey",
            "APIKey",
            "accessKey",
            "clientSecret",
            "Authorization",
            "HTTPAuthorization",
            "oauth2Token",
            "session_id",
            "db_auth",
        ] {
            assert!(is_sensitive_key(key), "{key} 应被视为敏感字段");
        }
        for key in ["compass", "bypass", "author", "monkey", "keyboard"] {
            assert!(!is_sensitive_key(key), "{key} 不应被误伤");
        }
    }

    #[test]
    fn plugin_manifest_secret_fields_are_stripped() {
        let (core, root) = setup();
        let app_id = "0123456789abcdef";
        let app_root = core.data_root.app_data_dir(app_id);
        let plugin_dir = app_root.join("plugins").join("demo");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("plugin.json"),
            br#"{"id":"demo","config":[{"key":"custom_cred","type":"password"},{"key":"token","secret":true},{"key":"url","type":"url"}]}"#,
        )
        .unwrap();
        let bytes = br#"{
          "schemaVersion":1,
          "theme":{"mode":"dark"},
          "plugins":{"demo":{"enabled":true,"config":{"custom_cred":"x","token":"y","url":"https://example.test"}}},
          "app":{}
        }"#;
        let (out, removed) = sanitize_app_config(&app_root, &core.data_root.root, bytes).unwrap();
        assert_eq!(removed, 2);
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert!(v["plugins"]["demo"]["config"].get("custom_cred").is_none());
        assert!(v["plugins"]["demo"]["config"].get("token").is_none());
        assert_eq!(
            v["plugins"]["demo"]["config"]["url"],
            "https://example.test"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn profile_plan_normalizes_and_clears_allowed_apps() {
        let (core, _root) = setup();
        let (mut state, _files) = build_state(&core, "manual").unwrap();
        let profile = |id: &str, access: &str, allowed: &str| crate::secrets::Profile {
            id: id.into(),
            access_target: access.into(),
            allowed_apps: vec![allowed.into()],
            ..Default::default()
        };
        state.profiles = vec![
            profile(" new ", "t1", "app"),
            profile("new", "t1", "app"),
            profile("dup", "t2", "app"),
            profile("dup", "t3", "app"),
        ];
        let plan = plan_profile_restore(&state, &HashMap::new());
        assert_eq!(plan.additions.len(), 2);
        assert_eq!(plan.invalid.len(), 2);
        assert!(plan.additions.iter().all(|p| p.allowed_apps.is_empty()));
        assert!(!profile_allows(&plan, "app", "new"));
        assert!(!profile_allows(&plan, "app", "dup"));
        assert_eq!(plan.items[0]["willRestore"], false);
        assert_eq!(plan.items[1]["willRestore"], true);
    }

    #[test]
    fn restore_ack_guard_rejects_privileged_state() {
        let (core, _root) = setup();
        let (mut state, _files) = build_state(&core, "manual").unwrap();
        state.shell_config.autostart = true;
        let running = HashSet::new();
        assert!(validate_restore_state(&state, &running, false).is_err());
        assert!(validate_restore_state(&state, &running, true).is_ok());
        assert!(has_privileged_restore(&state));
    }

    #[test]
    fn restore_app_config_enforces_size_limit() {
        let root = std::env::temp_dir().join(format!("xshell-backup-size-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let big = vec![b' '; MAX_APP_CONFIG_BYTES as usize + 1];
        let err = restore_app_config(&root, &big).unwrap_err();
        assert!(err.contains("1 MiB"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn backup_kind_and_content_hash_are_stable() {
        let (core, _root) = setup();
        let (state, _files) = build_state(&core, "auto").unwrap();
        assert_eq!(state.kind, "auto");
        assert!(!state.device_id.is_empty());
        assert_eq!(state.content_hash.len(), 64);
        let base = state_content_hash(&state).unwrap();
        assert_eq!(base, state.content_hash);

        let mut volatile = state.clone();
        volatile.created_at += 1;
        volatile.kind = "safety".into();
        volatile.device_id = "other".into();
        volatile.shell_version = "0.0.0".into();
        volatile.device = "other-device".into();
        volatile.content_hash = "changed".into();
        assert_eq!(state_content_hash(&volatile).unwrap(), base);

        let mut changed = state.clone();
        changed.shell_config.panel.width += 1.0;
        assert_ne!(state_content_hash(&changed).unwrap(), base);
        let mut warning_only = state.clone();
        warning_only.config_warnings.push("content changed".into());
        assert_eq!(state_content_hash(&warning_only).unwrap(), base);
        assert!(valid_backup_kind("manual"));
        assert!(valid_backup_kind("auto"));
        assert!(valid_backup_kind("safety"));
        assert!(!valid_backup_kind("sync"));
        assert_eq!(kind_from_id("20261216T071500Z-123-auto"), "auto");
        assert_eq!(kind_from_id("20261216T071500Z-123-safety"), "safety");
        assert_eq!(kind_from_id("20261216T071500Z-123-manual"), "manual");
        assert_eq!(kind_from_id("20261216T071500Z-123"), "manual");
    }

    #[test]
    fn old_state_without_m2b_fields_parses() {
        let (core, _root) = setup();
        let (state, _files) = build_state(&core, "manual").unwrap();
        let mut json = serde_json::to_value(&state).unwrap();
        let obj = json.as_object_mut().unwrap();
        obj.remove("kind");
        obj.remove("device_id");
        obj.remove("content_hash");
        let old: State = serde_json::from_value(json).unwrap();
        assert_eq!(old.kind, "manual");
        assert!(old.device_id.is_empty());
        assert!(old.content_hash.is_empty());
    }

    #[test]
    fn missing_plugin_hints_report_shared_plugins() {
        let (core, _root) = setup();
        let dir = core.data_root.plugins_dir().join("demo-plugin");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            br#"{"id":"demo-plugin","version":"1.0.0"}"#,
        )
        .unwrap();
        let (state, _files) = build_state(&core, "manual").unwrap();
        let (missing, _diffs) = missing_plugin_info(&state, &plugin_inventory(&core));
        assert!(missing.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
        let (missing, _diffs) = missing_plugin_info(&state, &plugin_inventory(&core));
        assert!(
            missing
                .iter()
                .any(|p| p["id"] == "demo-plugin" && p["scope"] == "shared")
        );
    }

    #[test]
    fn cos_last_modified_timestamp_parses_utc() {
        assert_eq!(cos_stamp_ms("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(cos_stamp_ms("2000-01-01T00:00:00Z"), Some(946_684_800_000));
        assert_eq!(cos_stamp_ms("not-a-date"), None);
    }

    #[test]
    fn plugin_inventory_includes_install_record() {
        let (core, _root) = setup();
        let dir = core.data_root.plugins_dir().join("signed-plugin");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            br#"{"id":"signed-plugin","version":"2.0.0"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join(".xshell-install.json"),
            br#"{"source":"package","signed":true,"keyId":"pub-1","dev":false,"installedAt":1}"#,
        )
        .unwrap();
        let inv = plugin_inventory(&core);
        let p = inv
            .iter()
            .find(|p| p["id"] == "signed-plugin")
            .expect("应扫描到插件");
        assert_eq!(p["install"]["signed"], true);
        assert_eq!(p["install"]["keyId"], "pub-1");
        assert_eq!(p["install"]["source"], "package");
    }

    #[test]
    fn plugin_data_is_opt_in_and_kind_filtered() {
        let (core, _root) = setup();
        let app_id = "0123456789abcdef";
        let app = AppRecord {
            app_id: app_id.into(),
            origin: "https://example.test".into(),
            start_url: "https://example.test/".into(),
            name: "测试应用".into(),
            short_name: None,
            icon_path: None,
            manifest_snapshot: "{}".into(),
            manifest_hash: String::new(),
            declared_perms: vec![],
            declared_hosts: vec![],
            created_at: 0,
        };
        let plugin_dir = core
            .data_root
            .app_data_dir(app_id)
            .join(PLUGIN_DATA_DIR)
            .join("demo");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(plugin_dir.join("state.json"), br#"{"k":1}"#).unwrap();
        let mut warnings = Vec::new();
        // 没有 backup.json 声明时，即使有数据也不进入快照。
        let (entries, files) = scan_plugin_data(&core, &[app.clone()], "manual", &mut warnings);
        assert!(entries.is_empty() && files.is_empty());

        std::fs::write(plugin_dir.join(PLUGIN_DATA_DECL), br#"{"data":"manual"}"#).unwrap();
        let (entries, files) = scan_plugin_data(&core, &[app.clone()], "auto", &mut warnings);
        assert!(entries.is_empty() && files.is_empty());
        let (entries, files) = scan_plugin_data(&core, &[app], "manual", &mut warnings);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].plugin_id, "demo");
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].key,
            "apps/0123456789abcdef/plugin-data/demo/state.json"
        );
        assert!(warnings.is_empty());
    }

    #[test]
    fn sync_candidate_ids_parse_device_and_sort_prefix() {
        let id = "20261216T000000Z-123-abcd1234-auto";
        assert_eq!(device_segment_from_id(id), Some("abcd1234"));
        assert_eq!(id_sort_prefix(id), "20261216T000000Z-123");
        assert_eq!(device_short_of("abcd1234zzzz"), "abcd1234");
        assert_eq!(device_short_of(""), "dev");
    }
}
