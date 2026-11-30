//! 审计日志（§17.2-4「审计日志」）。
//!
//! 权限系统需要可回溯：谁在何时对哪个 App、哪个目录做了什么。壳以**追加写**的 JSONL
//! 记录在 `<DataRoot>/audit/shell-YYYYMMDD.jsonl`，按天分文件、保留最近 30 个文件。
//!
//! 设计约束：
//! - **尽力而为**：审计写入失败绝不影响业务调用（磁盘满 / 只读）。
//! - **不落敏感内容**：只记录能力名、grant_id、相对路径、结果码，绝不记录文件正文或 token。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

/// 保留最近的审计文件数量（按天切分）。
const KEEP_FILES: usize = 30;
/// 单个审计文件的体积上限：超过后当天不再追加，避免异常调用写满磁盘。
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

pub struct Audit {
    dir: PathBuf,
    seq: AtomicU64,
}

impl Audit {
    /// 打开（或创建）审计目录，并清理过期文件。
    pub fn new(data_root: &Path) -> Self {
        let dir = data_root.join("audit");
        let _ = std::fs::create_dir_all(&dir);
        prune(&dir);
        Self {
            dir,
            seq: AtomicU64::new(0),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 记录一条事件。`detail` 由调用方构造，应只含元数据。
    pub fn record(&self, event: &str, app_id: Option<&str>, detail: Value) {
        let now = crate::util::now_ms();
        let line = json!({
            "ts": now,
            "event": event,
            "app_id": app_id,
            "pid": std::process::id(),
            "seq": self.seq.fetch_add(1, Ordering::Relaxed),
            "detail": detail,
        });
        let path = self.dir.join(format!("shell-{}.jsonl", date_stamp(now)));
        if std::fs::metadata(&path).is_ok_and(|m| m.len() >= MAX_FILE_BYTES) {
            return;
        }
        let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        else {
            return;
        };
        if let Ok(s) = serde_json::to_string(&line) {
            let _ = writeln!(f, "{s}");
        }
    }
}

/// 以 `YYYYMMDD` 生成按天切分的文件名（本地时区由调用方保证，这里按 UTC）。
fn date_stamp(now_ms: i64) -> String {
    let (y, m, d) = civil_from_days(now_ms.div_euclid(86_400_000));
    format!("{y:04}{m:02}{d:02}")
}

/// 由「1970-01-01 起算的天数」得到公历年月日（Howard Hinnant 算法）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 只保留最近 `KEEP_FILES` 个审计文件。
fn prune(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension().and_then(|e| e.to_str()) == Some("jsonl")
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("shell-"))
        })
        .collect();
    files.sort();
    if files.len() <= KEEP_FILES {
        return;
    }
    let drop_count = files.len() - KEEP_FILES;
    for p in files.into_iter().take(drop_count) {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_are_correct() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(20_726), (2026, 9, 30));
    }

    #[test]
    fn records_append_as_jsonl() {
        let root = std::env::temp_dir().join(format!("xshell-audit-{}", crate::util::new_token()));
        std::fs::create_dir_all(&root).unwrap();
        let a = Audit::new(&root);
        a.record("test.event", Some("app1"), json!({ "k": 1 }));
        a.record("test.event", None, json!({}));

        let files: Vec<_> = std::fs::read_dir(root.join("audit"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(files.len(), 1);
        let text = std::fs::read_to_string(files[0].path()).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let v: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(v["event"], "test.event");
        assert_eq!(v["app_id"], "app1");
        assert_eq!(v["detail"]["k"], 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
