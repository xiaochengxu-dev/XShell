//! 应用自带扩展（本地服务）：壳只做「开关 + 转发」。
//!
//! 契约（见 `docs/本地引擎托管与端口治理方案.md`）：
//! - 扩展的安装 / 删除 / 配置 / 更新由**应用自己**负责（XPlayer 的插件系统）；
//! - 壳只提供：用户确认后启动进程、停止、状态查询，以及把 `svc.localhost/<id>/...`
//!   转发到该进程的 loopback 端口；
//! - 壳不持久化 exe 路径与参数（只存确认过的 spec hash，见 `db::upsert_svc_approval`），
//!   每次启动由应用带回 spec，hash 对不上就要求重新确认。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};

/// 页面侧逻辑主机（逻辑名由壳统一提供，应用不感知端口）。
pub const HOST: &str = "svc.localhost";

/// 启动后等待健康检查的总时长。
pub const HEALTH_TIMEOUT: Duration = Duration::from_secs(15);
const HEALTH_STEP: Duration = Duration::from_millis(250);

/// 服务的鉴权模式（v0.7，见 `docs/xshell-v0.7-插件会话.md`）。
///
/// - `None`：老行为——插件自己管密码，壳只做传输；
/// - `Shell`：壳给子进程 `XSHELL_SVC_PUBKEY` / `XSHELL_SVC_ID`，并在转发时注入
///   `X-Shell-Session` 票据，应用因此不必再让用户设访问密码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvcAuth {
    None,
    Shell,
}

/// v0.8：插件声明的一个凭据用途（purpose + 要注入的环境量名）。
///
/// **值不在这里**：`Spec` 会进 Debug / 审计 / spec hash，值只经 [`SpawnSecrets`] 走 stdin。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SvcSecret {
    pub purpose: String,
    /// （角色, 环境量名），角色如 `access_key` / `secret_key`；按角色排序，保证 hash 稳定。
    pub env: Vec<(String, String)>,
    /// 仅 cos_gateway：壳网关按 `apps/<app_id>/` 给对象请求加前缀。
    pub prefix: bool,
}

/// 启动时注入给子进程的凭据：只在内存，**不实现 Debug**（防止被日志打印）。
pub struct SpawnSecrets {
    pub purposes: Vec<String>,
    /// 每个 purpose 一行 JSON，写进 stdin 后立即关闭管道。
    pub lines: Vec<String>,
}

impl std::fmt::Debug for SpawnSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 只暴露"有哪些用途"，绝不暴露值。
        f.debug_struct("SpawnSecrets")
            .field("purposes", &self.purposes)
            .field("lines", &format_args!("<{} 行已隐藏>", self.lines.len()))
            .finish()
    }
}

/// 一次启动需要的全部信息；bridge 0.5 起由 manifest 的 `x_shell.svc` 声明派生。
#[derive(Debug, Clone)]
pub struct Spec {
    pub id: String,
    pub exe: String,
    pub args: Vec<String>,
    pub health: String,
    /// v0.7：`auth:"shell"` 才会注入票据、才给子进程公钥。
    pub auth: SvcAuth,
    /// v0.8：插件声明的凭据用途（只有名字，**没有值**）。
    pub secrets: Vec<SvcSecret>,
    /// v0.9：服务侧 COS 网关声明（只有名字；旧壳没有这个字段）。
    pub cos_gateway: Option<SvcSecret>,
    /// 声明里的 artifact sha256：换插件版本必须重新确认。
    pub artifact_sha256: Option<String>,
    /// 子进程工作目录。壳自启时 cwd 是 System32，服务在 cwd 下建 `data/` 会直接失败；
    /// 由调用方给一个可写目录（通常是 `<appdata>/svc/<id>`）。
    pub cwd: Option<PathBuf>,
}

impl Spec {
    /// 只用于判断「用户确认过的启动参数有没有变」，不是安全哈希。
    pub fn hash(&self) -> String {
        let mut h = 0x811c9dc5u32;
        let mut feed = |s: &str| {
            for b in s.as_bytes() {
                h ^= *b as u32;
                h = h.wrapping_mul(0x01000193);
            }
        };
        feed(&self.exe);
        feed("\u{1f}");
        for a in &self.args {
            feed(a);
            feed("\u{1e}");
        }
        feed(&self.health);
        feed("\u{1f}");
        // v0.8：凭据声明变了（多了/少了用途、换了环境量名）也要重新确认。
        for s in &self.secrets {
            feed(&s.purpose);
            feed("\u{1e}");
            for (role, name) in &s.env {
                feed(role);
                feed("\u{1c}");
                feed(name);
                feed("\u{1d}");
            }
            feed("\u{1f}");
        }
        if let Some(gw) = &self.cos_gateway {
            feed("cos-gateway:");
            feed(&gw.purpose);
            feed("\u{1e}");
            feed(if gw.prefix {
                "prefix:app"
            } else {
                "prefix:root"
            });
            feed("\u{1e}");
            for (role, name) in &gw.env {
                feed(role);
                feed("\u{1c}");
                feed(name);
                feed("\u{1d}");
            }
            feed("\u{1f}");
        }
        // 鉴权模式变了也要重新确认：它决定壳会不会给这个服务注入票据、发公钥。
        feed(match self.auth {
            SvcAuth::None => "auth:none",
            SvcAuth::Shell => "auth:shell",
        });
        if let Some(sha) = &self.artifact_sha256 {
            feed("\u{1f}");
            feed(sha);
        }
        format!("{h:08x}")
    }
}

struct Running {
    port: u16,
    child: Child,
    /// 启动这份实例时的 spec 指纹：变了要重启，没变就复用（多窗口同时 start 不会互相踢）。
    spec_hash: String,
    /// 该实例是否声明了 `auth:"shell"`（决定转发时要不要注入票据）。
    shell_auth: bool,
    /// Job 句柄（壳退出时 OS 负责杀子进程）。
    #[cfg(windows)]
    job: isize,
}

impl Drop for Running {
    /// 只要从表里移除（stop / 崩溃回收 / 壳退出）就统一清理：杀进程 + 关 Job。
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        #[cfg(windows)]
        if self.job != 0 {
            unsafe {
                CloseHandle(self.job as HANDLE);
            }
            self.job = 0;
        }
    }
}

/// 运行中的扩展：按 (app_id, service_id) 隔离。
pub struct Supervisor {
    inner: Mutex<HashMap<(String, String), Running>>,
    /// v0.7 的临时签名器（壳每次启动一把；随机源不可用时为 None，退化成「不注入」）。
    signer: Option<crate::svcsession::Signer>,
    /// v0.8：每个扩展最近一次启动失败的原因（面板「插件…」展示；只在内存，不落盘）。
    last_error: Mutex<HashMap<(String, String), (String, i64)>>,
}

impl Default for Supervisor {
    fn default() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            signer: crate::svcsession::Signer::try_new().ok(),
            last_error: Mutex::new(HashMap::new()),
        }
    }
}

impl Supervisor {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记下/清掉最近一次启动失败原因（面板展示用）。
    pub fn set_last_error(&self, app: &str, id: &str, msg: Option<String>) {
        let Ok(mut map) = self.last_error.lock() else {
            return;
        };
        let key = (app.to_string(), id.to_string());
        match msg {
            Some(m) => {
                map.insert(key, (m, crate::util::now_ms()));
            }
            None => {
                map.remove(&key);
            }
        }
    }

    /// 最近一次启动失败（消息, 时间戳 ms）。
    pub fn last_error(&self, app: &str, id: &str) -> Option<(String, i64)> {
        let map = self.last_error.lock().ok()?;
        map.get(&(app.to_string(), id.to_string())).cloned()
    }

    /// 本实例的公钥（base64url，无 padding）；随机源不可用时 None（= 不注入票据）。
    pub fn pubkey_b64(&self) -> Option<String> {
        self.signer.as_ref().map(|s| s.public_b64())
    }

    /// 给「声明了 `auth:"shell"` 且正在跑」的服务签一张票据；不满足条件 → Err（不注入）。
    pub fn ticket(&self, app: &str, id: &str, origin: &str) -> Result<String, String> {
        let Some(signer) = self.signer.as_ref() else {
            return Err("本实例没有可用的会话签名器".into());
        };
        if !self.shell_auth(app, id) {
            return Err("该服务没有声明 auth:shell".into());
        }
        signer.ticket(app, id, origin)
    }

    /// 该 (app, svc) 是否声明了 `auth:"shell"` 且还在跑。
    pub fn shell_auth(&self, app: &str, id: &str) -> bool {
        let Ok(mut map) = self.inner.lock() else {
            return false;
        };
        let key = (app.to_string(), id.to_string());
        let dead = match map.get_mut(&key) {
            Some(r) => matches!(r.child.try_wait(), Ok(Some(_))),
            None => return false,
        };
        if dead {
            map.remove(&key);
            return false;
        }
        map.get(&key).is_some_and(|r| r.shell_auth)
    }

    /// 运行中返回端口；进程已退出则顺手回收（崩溃/被外部杀掉后不再假装 running）。
    pub fn status(&self, app: &str, id: &str) -> Option<u16> {
        let Ok(mut map) = self.inner.lock() else {
            return None;
        };
        let key = (app.to_string(), id.to_string());
        let dead = match map.get_mut(&key) {
            Some(r) => matches!(r.child.try_wait(), Ok(Some(_))),
            None => return None,
        };
        if dead {
            map.remove(&key);
            None
        } else {
            map.get(&key).map(|r| r.port)
        }
    }

    pub fn stop(&self, app: &str, id: &str) -> bool {
        let Ok(mut map) = self.inner.lock() else {
            return false;
        };
        map.remove(&(app.to_string(), id.to_string())).is_some()
    }

    pub fn stop_app(&self, app: &str) {
        let keys: Vec<(String, String)> = match self.inner.lock() {
            Ok(m) => m.keys().filter(|(a, _)| a == app).cloned().collect(),
            Err(_) => return,
        };
        for (a, id) in keys {
            self.stop(&a, &id);
        }
    }

    /// 启动并等健康检查；**会阻塞到健康或超时**，调用方必须放到工作线程。
    /// 端口由壳动态分配；绑定冲突（子进程很快退出）会自动换端口重试，最多 3 次。
    ///
    /// **幂等**：同一份 spec 已经在本 App 下跑着就直接复用（返回现有端口）。
    /// 否则多窗口/多入口各调一次 start，会把别人正在用的实例换掉——端口变了，
    /// 正在进行的请求就断了。
    pub fn start(&self, app: &str, spec: &Spec) -> Result<u16, String> {
        self.start_with_secrets(app, spec, None)
    }

    /// v0.8：带凭据注入的启动。`secrets` 只在这里被写进子进程 stdin，值不进 env/argv。
    pub fn start_with_secrets(
        &self,
        app: &str,
        spec: &Spec,
        secrets: Option<&SpawnSecrets>,
    ) -> Result<u16, String> {
        let want = spec.hash();
        if let Some(port) = self.reuse(app, &spec.id, &want) {
            return Ok(port);
        }
        self.stop(app, &spec.id);
        let mut last = String::new();
        for _ in 0..3 {
            match self.try_start(app, spec, secrets) {
                Ok(port) => return Ok(port),
                Err(e) => last = e,
            }
        }
        Err(if last.is_empty() {
            "扩展启动失败".to_string()
        } else {
            last
        })
    }

    /// 已运行且 spec 未变 → 现有端口；进程已死或 spec 变了 → None（调用方走重启）。
    fn reuse(&self, app: &str, id: &str, want: &str) -> Option<u16> {
        let mut map = self.inner.lock().ok()?;
        let key = (app.to_string(), id.to_string());
        let dead = match map.get_mut(&key) {
            Some(r) => matches!(r.child.try_wait(), Ok(Some(_))),
            None => return None,
        };
        if dead {
            map.remove(&key);
            return None;
        }
        map.get(&key)
            .filter(|r| r.spec_hash == want)
            .map(|r| r.port)
    }

    fn try_start(
        &self,
        app: &str,
        spec: &Spec,
        secrets: Option<&SpawnSecrets>,
    ) -> Result<u16, String> {
        let port = pick_port()?;
        let mut cmd = Command::new(&spec.exe);
        // 壳自启时工作目录是 System32；服务用相对路径写 data/ 会直接退出。
        // 先建好可写的 cwd，再让子进程从这里启动。
        if let Some(dir) = spec.cwd.as_deref() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("创建服务数据目录失败（{}）：{e}", dir.display()))?;
            cmd.current_dir(dir);
        }
        let stdin = if secrets.is_some() {
            Stdio::piped() // v0.8：声明了凭据用途才开管道（值走这里，不走 env）
        } else {
            Stdio::null()
        };
        cmd.args(substitute(&spec.args, port))
            .stdin(stdin)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(s) = secrets {
            // 只告诉插件"有哪些用途"，值本身在 stdin 的第一行 JSON 里。
            cmd.env("XSHELL_SECRET_PURPOSES", s.purposes.join(","));
        }
        // v0.7：声明了 auth:shell 才给公钥与自己的 service id；插件据此验票据。
        // 公钥不是秘密（私钥只在壳内存），漏进审计/命令行也无害。
        if spec.auth == SvcAuth::Shell {
            if let Some(pubkey) = self.pubkey_b64() {
                cmd.env(crate::svcsession::ENV_PUBKEY, pubkey)
                    .env(crate::svcsession::ENV_SVC_ID, spec.id.clone());
            }
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动扩展失败（{}）：{e}", spec.exe))?;
        if let Some(s) = secrets {
            if let Some(mut pipe) = child.stdin.take() {
                use std::io::Write;
                for line in &s.lines {
                    if pipe.write_all(line.as_bytes()).is_err() || pipe.write_all(b"\n").is_err() {
                        break;
                    }
                }
                let _ = pipe.flush();
                // 离开作用域即关闭管道：插件读到 EOF 后不会再等。
            }
        }
        #[cfg(windows)]
        let job = match create_job(&child) {
            Ok(j) => j,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        if !wait_healthy(port, &spec.health, HEALTH_TIMEOUT, &mut child) {
            let _ = child.kill();
            let _ = child.wait();
            #[cfg(windows)]
            unsafe {
                CloseHandle(job as HANDLE);
            }
            return Err(format!(
                "扩展启动后 {} 秒内健康检查未通过（{}）",
                HEALTH_TIMEOUT.as_secs(),
                spec.health
            ));
        }
        let Ok(mut map) = self.inner.lock() else {
            let _ = child.kill();
            return Err("内部状态锁失败".into());
        };
        map.insert(
            (app.to_string(), spec.id.clone()),
            Running {
                port,
                child,
                spec_hash: spec.hash(),
                shell_auth: spec.auth == SvcAuth::Shell,
                #[cfg(windows)]
                job,
            },
        );
        Ok(port)
    }
}

fn pick_port() -> Result<u16, String> {
    let l = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("分配端口失败：{e}"))?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    drop(l);
    Ok(port)
}

fn substitute(args: &[String], port: u16) -> Vec<String> {
    args.iter()
        .map(|a| a.replace("{port}", &port.to_string()))
        .collect()
}

fn wait_healthy(port: u16, path: &str, timeout: Duration, child: &mut Child) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        // 子进程提前退出（最常见：端口被抢、exe 参数错），立即失败换端口重试。
        if matches!(child.try_wait(), Ok(Some(_))) {
            return false;
        }
        if probe(port, path) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(HEALTH_STEP);
    }
}

fn probe(port: u16, path: &str) -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        }
    );
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 64];
    match s.read(&mut buf) {
        Ok(n) if n > 0 => {
            let head = String::from_utf8_lossy(&buf[..n]);
            head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200")
        }
        _ => false,
    }
}

#[cfg(windows)]
fn create_job(child: &Child) -> Result<isize, String> {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err("创建 Job 对象失败".into());
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 {
            CloseHandle(job);
            return Err("设置 Job 失败".into());
        }
        let handle = child.as_raw_handle() as HANDLE;
        if AssignProcessToJobObject(job, handle) == 0 {
            CloseHandle(job);
            return Err("把扩展加入 Job 失败".into());
        }
        Ok(job as isize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_changes_with_args() {
        let a = Spec {
            id: "x".into(),
            exe: "C:/a.exe".into(),
            args: vec!["web".into(), "-p".into(), "{port}".into()],
            health: "/h".into(),
            auth: SvcAuth::None,
            secrets: Vec::new(),
            cos_gateway: None,
            artifact_sha256: None,
            cwd: None,
        };
        let mut b = a.clone();
        b.args[0] = "serve".into();
        assert_ne!(a.hash(), b.hash());
        let mut c = a.clone();
        c.artifact_sha256 = Some("ab".repeat(32));
        assert_ne!(a.hash(), c.hash(), "换插件版本必须改变 hash");
        assert_eq!(a.hash(), a.clone().hash());
        let mut d = a.clone();
        d.auth = SvcAuth::Shell;
        assert_ne!(
            a.hash(),
            d.hash(),
            "换成壳会话模式必须改变 hash（要重新确认）"
        );
    }

    #[test]
    fn substitute_replaces_port() {
        let args = vec!["web".to_string(), "-p".to_string(), "{port}".to_string()];
        assert_eq!(substitute(&args, 37777), vec!["web", "-p", "37777"]);
    }

    #[test]
    fn pick_port_is_bindable() {
        let p = pick_port().unwrap();
        assert!(p > 0);
        assert!(TcpListener::bind(("127.0.0.1", p)).is_ok());
    }

    #[test]
    fn probe_accepts_200() {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let th = std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let mut b = [0u8; 512];
                let _ = s.read(&mut b);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
            }
        });
        assert!(probe(port, "/api/ai/index"));
        th.join().unwrap();
    }

    /// 最小 HTTP stub（raw TcpListener，不需要管理员）。
    #[cfg(windows)]
    fn stub_script(tag: &str) -> std::path::PathBuf {
        let script = std::env::temp_dir().join(format!("xshell-svc-stub-{tag}.ps1"));
        std::fs::write(
            &script,
            r#"
param([int]$Port)
$l = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, $Port)
$l.Start()
while ($true) {
  $c = $l.AcceptTcpClient()
  $s = $c.GetStream()
  $b = New-Object byte[] 1024
  [void]$s.Read($b, 0, 1024)
  $r = [Text.Encoding]::ASCII.GetBytes("HTTP/1.1 200 OK`r`nContent-Length: 0`r`nConnection: close`r`n`r`n")
  $s.Write($r, 0, $r.Length)
  $s.Close()
  $c.Close()
}
"#,
        )
        .unwrap();
        script
    }

    /// 多插件/多服务隔离：同一个 App 可以跑多个服务，不同 App 可以用同一个 service id。
    #[cfg(windows)]
    #[test]
    fn runs_multiple_services_and_isolates_stop() {
        let script = stub_script("multi");
        let spec = service_spec(&script, "s1");
        let sup = Supervisor::new();

        let p1 = sup.start("app-a", &spec).unwrap();
        let mut spec2 = spec.clone();
        spec2.id = "s2".into();
        let p2 = sup.start("app-a", &spec2).unwrap();
        let mut spec3 = spec.clone();
        spec3.id = "s1".into();
        let p3 = sup.start("app-b", &spec3).unwrap();
        assert_ne!(p1, p2);
        assert_ne!(p1, p3);
        assert_eq!(sup.status("app-a", "s1"), Some(p1));
        assert_eq!(sup.status("app-a", "s2"), Some(p2));
        assert_eq!(sup.status("app-b", "s1"), Some(p3));

        // 停一个不影响其它两个
        assert!(sup.stop("app-a", "s1"));
        assert_eq!(sup.status("app-a", "s1"), None);
        assert_eq!(sup.status("app-a", "s2"), Some(p2));
        assert_eq!(sup.status("app-b", "s1"), Some(p3));
        assert!(sup.stop("app-a", "s2"));
        assert!(sup.stop("app-b", "s1"));
        let _ = std::fs::remove_file(&script);
    }

    /// 幂等：同一份 spec 重复 start 复用同一实例（端口不变）；只有 spec 变了才重启。
    #[cfg(windows)]
    #[test]
    fn start_reuses_running_instance_when_spec_unchanged() {
        let script = stub_script("idem");
        let spec = service_spec(&script, "s1");
        let sup = Supervisor::new();

        let p1 = sup.start("app-a", &spec).unwrap();
        let p2 = sup.start("app-a", &spec).unwrap();
        assert_eq!(p1, p2, "同一 spec 必须复用实例，换端口会打断正在播放的请求");
        assert_eq!(sup.status("app-a", "s1"), Some(p1));

        // spec 变了（多一个参数）→ 必须重启，端口通常会变
        let mut changed = spec.clone();
        changed.args.push("--changed".into());
        let p3 = sup.start("app-a", &changed).unwrap();
        assert_ne!(p1, p3, "spec 变了必须重启");
        assert_eq!(sup.status("app-a", "s1"), Some(p3));

        assert!(sup.stop("app-a", "s1"));
        let _ = std::fs::remove_file(&script);
    }

    /// 子进程必须从 spec.cwd 启动：壳自启时的 System32 不可写，服务会在 cwd 下建 data/。
    #[cfg(windows)]
    #[test]
    fn start_runs_child_in_spec_cwd() {
        let dir = std::env::temp_dir().join(format!("xshell-svc-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("cwd.txt");
        let script = dir.join("stub.ps1");
        std::fs::write(
            &script,
            r#"
param([int]$Port, [string]$Out)
(Get-Location).Path | Set-Content -Encoding ASCII -Path $Out
$l = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, $Port)
$l.Start()
while ($true) {
  $c = $l.AcceptTcpClient()
  $s = $c.GetStream()
  $b = New-Object byte[] 1024
  [void]$s.Read($b, 0, 1024)
  $r = [Text.Encoding]::ASCII.GetBytes("HTTP/1.1 200 OK`r`nContent-Length: 0`r`nConnection: close`r`n`r`n")
  $s.Write($r, 0, $r.Length)
  $s.Close()
  $c.Close()
}
"#,
        )
        .unwrap();
        let mut spec = service_spec(&script, "cwd");
        spec.args.push(out.to_string_lossy().to_string());
        spec.cwd = Some(dir.clone());
        let sup = Supervisor::new();
        sup.start("app-cwd", &spec).expect("start with cwd");
        std::thread::sleep(std::time::Duration::from_millis(400));
        let got = std::fs::read_to_string(&out).unwrap();
        // 路径比较必须先 canonicalize：CI runner 的 temp_dir() 是 8.3 短名（RUNNER~1），
        // 子进程报的是长名，直接比字符串会假红。
        let got_path = std::fs::canonicalize(got.trim())
            .unwrap_or_else(|_| std::path::PathBuf::from(got.trim()));
        let want_path = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        assert_eq!(got_path, want_path, "child cwd was {got}");
        sup.stop("app-cwd", "cwd");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    fn service_spec(script: &std::path::Path, id: &str) -> Spec {
        Spec {
            id: id.to_string(),
            exe: "powershell.exe".to_string(),
            args: vec![
                "-NoProfile".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                script.to_string_lossy().to_string(),
                "{port}".into(),
            ],
            health: "/health".into(),
            auth: SvcAuth::None,
            secrets: Vec::new(),
            cos_gateway: None,
            artifact_sha256: None,
            cwd: None,
        }
    }
}
