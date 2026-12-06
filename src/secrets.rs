//! 机器级凭据档案（v0.8）。
//!
//! 一个档案 = 一组「Windows 凭据管理器里的目标名」，**只有名字，没有值**。
//! 应用不接触目标名，只引用档案 id；插件启动时壳才去读值、经 stdin 注入。
//!
//! 存储：`<DataRoot>/secrets/profiles.json`（0600，原子写）。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "profiles.json";
pub const MAX_PROFILES: usize = 32;

/// 一个凭据档案。字段全是元数据，**没有密钥**。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Profile {
    /// 稳定 id（应用只存这个）。小写字母/数字/-/_，1..40。
    pub id: String,
    /// 类型标记：`cos` / `s3` / `seaweedfs`，仅用于面板文案。
    #[serde(default)]
    pub kind: String,
    /// Access Key 的凭据目标名（成对存法时它就是唯一目标）。
    #[serde(default)]
    pub access_target: String,
    /// Secret Key 单独一条时的目标名（分开存法）；空 = 走成对（用户名/密码）。
    #[serde(default)]
    pub secret_target: String,
    /// 腾讯云 APPID（可选）：新账号没有桶时 ListBuckets 拿不到，建桶建议名要用。
    #[serde(default)]
    pub app_id: String,
    /// 允许使用这个档案的应用。空数组 = 谁都不允许（必须显式勾选）。
    #[serde(default)]
    pub allowed_apps: Vec<String>,
    #[serde(default)]
    pub note: String,
}

impl Profile {
    /// 值是否可读（只返回成功/失败，不返回任何值）。
    pub fn check_readable(&self) -> Result<(), String> {
        self.read_values().map(|_| ())
    }

    /// 读值（进内存）。失败一律 `Err`，调用方必须 fail-closed。
    pub fn read_values(&self) -> Result<(String, String), String> {
        if self.access_target.trim().is_empty() {
            return Err("凭据档案没有填目标名".to_string());
        }
        let (user, pass) = crate::credstore::read_generic(&self.access_target)?;
        if !self.secret_target.trim().is_empty() {
            let (user2, pass2) = crate::credstore::read_generic(&self.secret_target)?;
            let ak = single_value(&user, &pass);
            let sk = single_value(&user2, &pass2);
            if ak.is_empty() || sk.is_empty() {
                return Err("凭据里有一个是空的".to_string());
            }
            return Ok((ak, sk));
        }
        let (ak, sk) = split_pair(&user, &pass);
        if ak.is_empty() || sk.is_empty() {
            return Err("凭据里没有可用的 AccessKey/SecretKey".to_string());
        }
        Ok((ak, sk))
    }

    pub fn allows(&self, app_id: &str) -> bool {
        self.allowed_apps.iter().any(|a| a == app_id)
    }
}

/// 单值凭据：密码位优先，空则退回用户名位。
pub fn single_value(user: &str, pass: &str) -> String {
    let p = pass.trim();
    if !p.is_empty() {
        p.to_string()
    } else {
        user.trim().to_string()
    }
}

/// 成对存法：用户名 = AK、密码 = SK；密码是 JSON（`SecretId`/`SecretKey` 等）也认。
pub fn split_pair(user: &str, pass: &str) -> (String, String) {
    let trimmed = pass.trim();
    if trimmed.starts_with('{') {
        if let Ok(serde_json::Value::Object(map)) =
            serde_json::from_str::<serde_json::Value>(trimmed)
        {
            let pick = |keys: &[&str]| -> String {
                for k in keys {
                    for (mk, mv) in &map {
                        if mk.eq_ignore_ascii_case(k) {
                            if let Some(s) = mv.as_str() {
                                if !s.trim().is_empty() {
                                    return s.trim().to_string();
                                }
                            }
                        }
                    }
                }
                String::new()
            };
            let ak = pick(&["SecretId", "secret_id", "AccessKey", "access_key", "ak"]);
            let sk = pick(&["SecretKey", "secret_key", "sk"]);
            if !ak.is_empty() && !sk.is_empty() {
                return (ak, sk);
            }
        }
    }
    (user.trim().to_string(), trimmed.to_string())
}

/// 档案 id 是否合法（slug）。
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// 文件存储。
pub struct Profiles {
    dir: PathBuf,
}

impl Profiles {
    pub fn new(data_root: &Path) -> Self {
        Self {
            dir: data_root.join("secrets"),
        }
    }

    #[allow(dead_code)] // 单测用来读回文件，生产只走 load/get/upsert
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    pub fn load(&self) -> Vec<Profile> {
        let raw = match std::fs::read_to_string(self.path()) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        #[derive(Deserialize)]
        struct File {
            #[serde(default)]
            profiles: Vec<Profile>,
        }
        serde_json::from_str::<File>(&raw)
            .map(|f| f.profiles)
            .unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<Profile> {
        self.load().into_iter().find(|p| p.id == id)
    }

    /// 原子写：临时文件（0600）→ rename。
    fn save_all(&self, profiles: &[Profile]) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("创建凭据目录失败：{e}"))?;
        let body = serde_json::to_string_pretty(&serde_json::json!({ "profiles": profiles }))
            .map_err(|e| format!("序列化失败：{e}"))?;
        let tmp = self
            .dir
            .join(format!("{FILE_NAME}.tmp-{}", std::process::id()));
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp).map_err(|e| format!("写临时文件失败：{e}"))?;
            restrict_permissions(&tmp);
            f.write_all(body.as_bytes())
                .map_err(|e| format!("写临时文件失败：{e}"))?;
            f.sync_all().ok();
        }
        std::fs::rename(&tmp, self.path()).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("替换 profiles.json 失败：{e}")
        })
    }

    /// 新增或更新（按 id）。校验 id 与关键字段。
    pub fn upsert(&self, mut p: Profile) -> Result<(), String> {
        p.id = p.id.trim().to_string();
        if !valid_id(&p.id) {
            return Err("档案 id 只能是小写字母/数字/-/_，长度 1..40".to_string());
        }
        if p.access_target.trim().is_empty() {
            return Err("必须填 AccessKey 的凭据目标名".to_string());
        }
        let mut all = self.load();
        if !all.iter().any(|x| x.id == p.id) && all.len() >= MAX_PROFILES {
            return Err(format!("凭据档案最多 {MAX_PROFILES} 个"));
        }
        match all.iter_mut().find(|x| x.id == p.id) {
            Some(old) => *old = p,
            None => all.push(p),
        }
        all.sort_by(|a, b| a.id.cmp(&b.id));
        self.save_all(&all)
    }

    pub fn remove(&self, id: &str) -> Result<bool, String> {
        let mut all = self.load();
        let before = all.len();
        all.retain(|p| p.id != id);
        if all.len() == before {
            return Ok(false);
        }
        self.save_all(&all)?;
        Ok(true)
    }
}

#[cfg(windows)]
fn restrict_permissions(path: &Path) {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    // 用 icacls 收成「仅当前用户」比手写 DACL 稳妥；失败不阻断（父目录 0700 兜底）。
    let who = std::env::var("USERNAME").unwrap_or_else(|_| "*".to_string());
    let _ = std::process::Command::new("icacls")
        .arg(path)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(format!("{who}:F"))
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .status();
}

#[cfg(not(windows))]
fn restrict_permissions(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_profiles() -> (Profiles, tempdir::TempDirLike) {
        // 每个测试用独立目录：同进程内并行跑，共用 pid 会互相删目录（踩过一次）。
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("xshell-secrets-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (Profiles::new(&dir), tempdir::TempDirLike(dir))
    }

    /// 极简临时目录（避免引第三方 crate）。
    mod tempdir {
        use std::path::{Path, PathBuf};
        pub struct TempDirLike(pub PathBuf);
        impl TempDirLike {
            pub fn path(&self) -> &Path {
                &self.0
            }
        }
        impl Drop for TempDirLike {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    fn profile(id: &str) -> Profile {
        Profile {
            id: id.to_string(),
            kind: "cos".to_string(),
            access_target: "x/a".to_string(),
            secret_target: "x/b".to_string(),
            allowed_apps: vec!["app1".to_string()],
            ..Default::default()
        }
    }

    #[test]
    fn store_roundtrip_and_remove() {
        let (store, dir) = tmp_profiles();
        assert!(store.load().is_empty());
        store.upsert(profile("cos-main")).unwrap();
        assert_eq!(store.load().len(), 1);
        assert!(store.get("cos-main").is_some());
        assert!(store.remove("cos-main").unwrap());
        assert!(!store.remove("cos-main").unwrap());
        assert!(dir.path().exists());
    }

    #[test]
    fn rejects_bad_id_and_empty_target() {
        let (store, _dir) = tmp_profiles();
        assert!(store.upsert(profile("Bad Id")).is_err());
        let mut p = profile("ok");
        p.access_target = "  ".into();
        assert!(store.upsert(p).is_err());
    }

    #[test]
    fn no_values_in_file() {
        let (store, _dir) = tmp_profiles();
        store.upsert(profile("cos-main")).unwrap();
        let text = std::fs::read_to_string(store.dir().join(FILE_NAME)).unwrap();
        assert!(!text.to_lowercase().contains("secret_key\":"));
        assert!(text.contains("\"access_target\""));
    }

    #[test]
    fn allowed_apps_is_explicit() {
        let p = profile("p");
        assert!(p.allows("app1"));
        assert!(!p.allows("app2"));
        assert!(!Profile::default().allows("app1"));
    }

    #[test]
    fn split_pair_forms() {
        assert_eq!(split_pair("AK", "SK"), ("AK".to_string(), "SK".to_string()));
        assert_eq!(
            split_pair("", r#"{"SecretId":"A","SecretKey":"S"}"#),
            ("A".to_string(), "S".to_string())
        );
        assert_eq!(
            split_pair("", r#"{"secret_id":"A","secret_key":"S"}"#),
            ("A".to_string(), "S".to_string())
        );
        let (ak, sk) = split_pair(" U ", " P ");
        assert_eq!((ak.as_str(), sk.as_str()), ("U", "P"));
    }

    #[test]
    fn single_value_prefers_password() {
        assert_eq!(single_value("user", "pass"), "pass");
        assert_eq!(single_value("user", "  "), "user");
    }

    #[test]
    fn missing_target_fails_closed() {
        let mut p = profile("p");
        p.access_target = format!("xshell-test-missing-{}", std::process::id());
        p.secret_target = String::new();
        assert!(p.read_values().is_err());
    }
}
