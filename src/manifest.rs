//! Manifest 获取与解析（§4.2 / §6.3 / §6.5）。
//!
//! 壳只解析 manifest，**绝不执行 App 代码**。支持：
//! - 直接指向 JSON manifest 的 URL；
//! - 指向 HTML 页面的 URL（自动发现 `<link rel="manifest">`）。

use std::time::Duration;

use serde::Deserialize;
use url::Url;

use crate::model::SHELL_VERSION;
use crate::util::{origin_of, sha256_hex};

/// manifest 响应体上限（防超大批量拉取）。
const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
/// 图标响应体上限。
const MAX_ICON_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct RawManifest {
    name: Option<String>,
    short_name: Option<String>,
    id: Option<String>,
    start_url: Option<String>,
    icons: Option<Vec<RawIcon>>,
    #[serde(default)]
    x_shell: Option<XShellExt>,
}

#[derive(Debug, Deserialize)]
struct RawIcon {
    src: Option<String>,
    /// 只认 `WxH`；`"any"`（SVG 常见）解析不出来，按「尺寸未知」处理。
    sizes: Option<String>,
}

#[derive(Debug, Deserialize)]
struct XShellExt {
    min_shell_version: Option<String>,
    #[serde(default)]
    permissions: Vec<String>,
    #[serde(default)]
    net: Option<RawNet>,
    /// bridge 0.5：应用声明的本机服务（`x_shell.svc`）。
    #[serde(default)]
    svc: Vec<RawSvc>,
}

#[derive(Debug, Deserialize, Default)]
struct RawNet {
    #[serde(default)]
    hosts: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawSvc {
    id: Option<String>,
    name: Option<String>,
    artifact: Option<RawArtifact>,
    #[serde(default)]
    args: Vec<String>,
    health: Option<String>,
    #[serde(default = "default_true")]
    start_on_open: bool,
    /// v0.7：`"none"`（缺省）| `"shell"`。壳据此决定是否发公钥、注入会话票据。
    #[serde(default)]
    auth: Option<String>,
    /// v0.8：插件需要的凭据用途（purpose + 环境量名）。值由壳经 stdin 注入。
    #[serde(default)]
    secrets: Vec<RawSecret>,
    /// v0.9：服务侧 COS 网关声明。旧壳忽略这个未知字段，继续走 `secrets` 的旧路径。
    #[serde(default)]
    cos_gateway: Option<RawSecret>,
}

/// manifest 里的一个凭据用途声明（只有名字，**不允许出现值**）。
#[derive(Debug, Deserialize)]
struct RawSecret {
    purpose: Option<String>,
    /// 环境量名 → 角色（如 `access_key` → `XDRIVE_S3_ACCESS_KEY`）。
    #[serde(default)]
    env: std::collections::BTreeMap<String, String>,
    /// 仅 `cos_gateway` 支持：网关按 `apps/<app_id>/` 给对象加前缀（旧壳忽略）。
    #[serde(default)]
    prefix: bool,
}

#[derive(Debug, Deserialize)]
struct RawArtifact {
    /// `remote`（缺省）= 同 origin 下载；`package` = 取共享插件包里随包携带的程序。
    #[serde(default)]
    source: Option<String>,
    url: Option<String>,
    /// `source: "package"` 时：共享插件 id（`<data_root>/plugins/<package>/`）。
    package: Option<String>,
    /// `source: "package"` 时：包内相对路径，必须形如 `svc/xxx.exe`。
    path: Option<String>,
    sha256: Option<String>,
    size: Option<u64>,
}

fn default_true() -> bool {
    true
}

/// 一个应用声明的本机服务（bridge 0.5，见 `docs/xshell-v0.5-本机服务直连.md` §3）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SvcDecl {
    pub id: String,
    pub name: String,
    /// 解析后的绝对 URL：与 manifest 同 origin，页面/应用都不能另指。
    /// `source: "package"` 时为空串，靠 `artifact_package` / `artifact_path` 定位。
    pub artifact_url: String,
    /// 随包程序：共享插件 id（`None` = 走 URL 下载）。
    pub artifact_package: Option<String>,
    /// 随包程序的包内相对路径（`svc/xxx.exe`）。
    pub artifact_path: Option<String>,
    /// v0.9：随包程序来自 App 私有插件目录（`<app>/data/plugins/<package>/`），
    /// 而不是共享插件目录（`<data_root>/plugins/<package>/`）。
    pub artifact_app_private: bool,
    pub artifact_sha256: String,
    pub artifact_size: Option<u64>,
    pub args: Vec<String>,
    pub health: String,
    pub start_on_open: bool,
    /// v0.7：鉴权模式（缺省 `None`）。`Shell` 时壳发公钥并注入 `X-Shell-Session`。
    pub auth: crate::service::SvcAuth,
    /// v0.8：凭据用途（只有名字；值启动时经 stdin 注入）。
    pub secrets: Vec<crate::service::SvcSecret>,
    /// v0.9：服务侧 COS 网关；与同名 `secrets` 用途二选一（新壳优先网关）。
    pub cos_gateway: Option<crate::service::SvcSecret>,
}

impl SvcDecl {
    /// 给 UI / 启动逻辑看的有效凭据用途：网关覆盖同名 `secrets`，并带上 gateway 标记。
    pub fn effective_secrets(&self) -> Vec<(&crate::service::SvcSecret, bool)> {
        let gateway_purpose = self.cos_gateway.as_ref().map(|g| g.purpose.as_str());
        let mut out = Vec::new();
        for s in &self.secrets {
            if gateway_purpose == Some(s.purpose.as_str()) {
                continue;
            }
            out.push((s, false));
        }
        if let Some(g) = &self.cos_gateway {
            out.push((g, true));
        }
        out
    }
}

/// 单个 App 最多声明的服务数。
pub const MAX_SVC_DECLS: usize = 8;
/// artifact 上限：64 MiB（超过就不是「插件」了）。
pub const MAX_ARTIFACT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SVC_ARG: usize = 512;
const MAX_SVC_HEALTH: usize = 256;

/// 拉取并规范化后的 manifest。
#[derive(Debug, Clone)]
pub struct FetchedManifest {
    pub manifest_url: String,
    /// manifest 声明的 `id`（缺省为空串）；参与 `app_id` 派生。
    pub id: Option<String>,
    pub origin: String,
    pub start_url: String,
    pub name: String,
    /// manifest 声明的 `short_name`（PWA 给主屏图标用的短名）：面板磁贴优先用它，
    /// 窗口标题仍用 `name`。空串/纯空白视为未声明。
    pub short_name: Option<String>,
    /// manifest 声明的权限上限（已与内置清单求交）。
    pub declared_perms: Vec<String>,
    /// manifest `x_shell.net.hosts` 声明的出网白名单（已归一化）。
    pub net_hosts: Vec<String>,
    /// 声明中出现的、壳并不认识或本版不支持的权限（用于提示）。
    pub unknown_perms: Vec<String>,
    pub icon_url: Option<String>,
    /// manifest 原文快照。
    pub snapshot: String,
    pub hash: String,
    pub min_shell_version: Option<String>,
}

fn agent() -> ureq::Agent {
    let cfg = ureq::config::Config::builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent(concat!("XShell/", env!("CARGO_PKG_VERSION")))
        .build();
    ureq::Agent::new_with_config(cfg)
}

/// 规范化用户输入的 URL（补齐 scheme）。
pub fn normalize_input_url(input: &str) -> Result<String, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("请输入应用 URL".into());
    }
    let with_scheme = if s.contains("://") {
        s.to_string()
    } else {
        format!("https://{s}")
    };
    let u = Url::parse(&with_scheme).map_err(|e| format!("URL 非法: {e}"))?;
    if u.scheme() != "https" && u.scheme() != "http" {
        return Err("仅支持 http/https URL".into());
    }
    Ok(u.to_string())
}

fn get_text(url: &str) -> Result<String, String> {
    let res = agent()
        .get(url)
        .call()
        .map_err(|e| format!("请求失败: {e}"))?;
    let mut body = res.into_body();
    body.with_config()
        .limit(MAX_MANIFEST_BYTES)
        .read_to_string()
        .map_err(|e| format!("读取响应失败: {e}"))
}

/// 从 HTML 中粗提取 `<link rel="manifest" href="...">`。
fn find_manifest_link(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut idx = 0;
    while let Some(pos) = lower[idx..].find("<link") {
        let start = idx + pos;
        let end = lower[start..]
            .find('>')
            .map(|e| start + e)
            .unwrap_or(lower.len());
        let tag = &html[start..end.min(html.len())];
        let tag_lower = tag.to_ascii_lowercase();
        if tag_lower.contains("rel=\"manifest\"")
            || tag_lower.contains("rel='manifest'")
            || tag_lower.contains("rel=manifest")
        {
            if let Some(href) = extract_attr(tag, "href") {
                return Some(href);
            }
        }
        idx = end + 1;
        if idx >= lower.len() {
            break;
        }
    }
    None
}

fn extract_attr(tag: &str, attr: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let key = format!("{attr}=");
    let pos = lower.find(&key)? + key.len();
    let rest = tag[pos..].trim_start();
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let inner = &rest[1..];
        let end = inner.find(quote)?;
        Some(inner[..end].to_string())
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

/// 选择一个图标 URL（优先尺寸最大的 png/svg）。
///
/// 尺寸声明解析不出来的条目（典型是只声明 `"sizes": "any"` 的 SVG）不能参与比大小，
/// 但没有带尺寸的候选时用它兜底——否则「只挂一张 SVG」的 PWA 会退化成占位图标。
fn pick_icon(manifest: &RawManifest, base: &Url) -> Option<String> {
    let icons = manifest.icons.as_ref()?;
    let mut best: Option<(u32, String)> = None;
    let mut any_size: Option<String> = None;
    for ic in icons {
        let Some(src) = ic.src.as_ref() else { continue };
        let size = ic
            .sizes
            .as_deref()
            .and_then(|s| s.split_whitespace().next())
            .and_then(|s| s.split('x').next())
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let Ok(abs) = base.join(src) else { continue };
        let abs = abs.to_string();
        if size == 0 {
            if any_size.is_none() {
                any_size = Some(abs);
            }
            continue;
        }
        if best.as_ref().map(|(s, _)| size > *s).unwrap_or(true) {
            best = Some((size, abs));
        }
    }
    best.map(|(_, u)| u).or(any_size)
}

/// 比较语义化版本号 `a >= b`（宽松实现）。
pub fn version_ge(a: &str, b: &str) -> bool {
    fn parts(v: &str) -> Vec<u32> {
        v.split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse().ok())
            .collect()
    }
    let (pa, pb) = (parts(a), parts(b));
    for i in 0..pa.len().max(pb.len()) {
        let x = *pa.get(i).unwrap_or(&0);
        let y = *pb.get(i).unwrap_or(&0);
        if x != y {
            return x > y;
        }
    }
    true
}

/// 拉取并解析 manifest。
pub fn fetch_manifest(input_url: &str) -> Result<FetchedManifest, String> {
    let start = normalize_input_url(input_url)?;
    let base = Url::parse(&start).map_err(|e| e.to_string())?;

    // 1. 先尝试直接按 manifest 解析
    let first = get_text(&start)?;
    let (manifest_text, manifest_url) = match serde_json::from_str::<RawManifest>(&first) {
        Ok(_) => (first.clone(), start.clone()),
        Err(_) => {
            // 2. 退化为 HTML 页面：发现 manifest 链接
            let href = find_manifest_link(&first).ok_or_else(|| {
                "该页面未声明 <link rel=\"manifest\">，无法作为 PWA 安装".to_string()
            })?;
            let murl = base
                .join(&href)
                .map_err(|e| format!("manifest 链接非法: {e}"))?
                .to_string();
            let text = get_text(&murl)?;
            (text, murl)
        }
    };

    let raw: RawManifest =
        serde_json::from_str(&manifest_text).map_err(|e| format!("manifest 不是合法 JSON: {e}"))?;

    let murl = Url::parse(&manifest_url).map_err(|e| e.to_string())?;

    // start_url：相对 manifest URL 解析；缺省则回退到页面 URL 的 origin 根。
    let start_url = match raw.start_url.as_deref() {
        Some(s) => murl
            .join(s)
            .map_err(|e| format!("start_url 非法: {e}"))?
            .to_string(),
        None => format!(
            "{}/",
            origin_of(&manifest_url).unwrap_or_else(|| manifest_url.clone())
        ),
    };

    let origin = origin_of(&start_url)
        .or_else(|| origin_of(&manifest_url))
        .ok_or_else(|| "无法确定应用 origin".to_string())?;

    // PWA 的 start_url 必须与 manifest 同源，否则注册 origin 与用户看到的来源不一致。
    let manifest_origin =
        origin_of(&manifest_url).ok_or_else(|| "无法确定 manifest 的 origin".to_string())?;
    if manifest_origin != origin {
        return Err(format!(
            "start_url 的 origin（{origin}）与 manifest 的 origin（{manifest_origin}）不一致"
        ));
    }

    let name = raw
        .name
        .clone()
        .or(raw.short_name.clone())
        .unwrap_or_else(|| origin.clone());
    // 短名只用于磁贴：空串/纯空白当作没声明（否则磁贴会变成一片空白）。
    let short_name = normalize_short_name(raw.short_name.as_deref());

    // 版本门槛
    if let Some(min) = raw
        .x_shell
        .as_ref()
        .and_then(|x| x.min_shell_version.clone())
    {
        if !version_ge(SHELL_VERSION, &min) {
            return Err(format!("该应用要求壳版本 >= {min}，当前 {SHELL_VERSION}"));
        }
    }

    // 权限：声明的上限中，剔除壳不认识的（记录为 unknown），并排除基线权限（基线免声明即得）。
    let known: Vec<&str> = crate::model::REQUESTABLE_PERMS
        .iter()
        .map(|(p, _)| *p)
        .collect();
    let mut declared = Vec::new();
    let mut unknown = Vec::new();
    for p in raw
        .x_shell
        .as_ref()
        .map(|x| x.permissions.clone())
        .unwrap_or_default()
    {
        if crate::model::BASELINE_PERMS.contains(&p.as_str()) {
            continue;
        }
        if known.contains(&p.as_str()) {
            if !declared.contains(&p) {
                declared.push(p);
            }
        } else if !unknown.contains(&p) {
            unknown.push(p);
        }
    }

    // 出网白名单：只允许静态域名（可 `*.` 前缀），IP / 通配在中间 / 端口一律拒。
    let net_hosts = parse_net_hosts(raw.x_shell.as_ref())?;

    // bridge 0.5：应用声明的本机服务（artifact 必须同 origin）。坏声明在安装时就失败，
    // 不在运行期才发现；声明本体保存于 snapshot，安装/启动时由 `parse_declarations` 再读。
    let _svc = parse_svc_decls(raw.x_shell.as_ref(), &origin)?;
    let icon_url = pick_icon(&raw, &murl);
    let snapshot = manifest_text.clone();
    let hash = sha256_hex(snapshot.as_bytes());

    Ok(FetchedManifest {
        manifest_url,
        id: raw.id.clone(),
        origin,
        start_url,
        name,
        short_name,
        declared_perms: declared,
        net_hosts,
        unknown_perms: unknown,
        icon_url,
        snapshot,
        hash,
        min_shell_version: raw.x_shell.and_then(|x| x.min_shell_version),
    })
}

/// manifest 的 `short_name`：只用于面板磁贴，空串/纯空白视为未声明。
fn normalize_short_name(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 解析并校验 `x_shell.net.hosts`（静态白名单）。
fn parse_net_hosts(x: Option<&XShellExt>) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for raw_host in x
        .and_then(|x| x.net.as_ref())
        .map(|n| n.hosts.clone())
        .unwrap_or_default()
    {
        let pat = crate::net::HostPattern::parse(&raw_host)
            .map_err(|e| format!("manifest net.hosts 非法（{raw_host}）：{e}"))?;
        let canonical = pat.canonical();
        if !out.contains(&canonical) {
            out.push(canonical);
        }
    }
    if out.len() > crate::net::MAX_STATIC_HOSTS {
        return Err(format!(
            "manifest net.hosts 最多 {} 条",
            crate::net::MAX_STATIC_HOSTS
        ));
    }
    Ok(out)
}

/// 从 manifest 快照解析 `x_shell.svc`。
///
/// 安装、启动、`svc.list` 都读这里：声明只有 manifest 这一份，不另存数据库。
pub fn parse_declarations(snapshot: &str, origin: &str) -> Result<Vec<SvcDecl>, String> {
    let raw: RawManifest =
        serde_json::from_str(snapshot).map_err(|e| format!("manifest 快照不是合法 JSON: {e}"))?;
    parse_svc_decls(raw.x_shell.as_ref(), origin)
}

fn parse_svc_decls(x: Option<&XShellExt>, origin: &str) -> Result<Vec<SvcDecl>, String> {
    let list: &[RawSvc] = x.map(|x| x.svc.as_slice()).unwrap_or(&[]);
    if list.len() > MAX_SVC_DECLS {
        return Err(format!("x_shell.svc 最多 {MAX_SVC_DECLS} 条"));
    }
    let base = Url::parse(origin).map_err(|e| format!("origin 非法: {e}"))?;
    let mut out: Vec<SvcDecl> = Vec::new();
    for raw in list {
        let id = raw.id.clone().unwrap_or_default();
        if !valid_svc_id(&id) {
            return Err(format!(
                "svc.id 非法（{id}）：需匹配 ^[a-z][a-z0-9_-]{{1,31}}$"
            ));
        }
        if out.iter().any(|d| d.id == id) {
            return Err(format!("svc.id 重复：{id}"));
        }

        let art = raw
            .artifact
            .as_ref()
            .ok_or_else(|| format!("svc.{id} 缺 artifact"))?;
        let source = art.source.as_deref().unwrap_or("remote");
        let (artifact_url, artifact_package, artifact_path) = match source {
            "remote" => {
                let raw_url = art
                    .url
                    .as_deref()
                    .ok_or_else(|| format!("svc.{id} 缺 artifact.url"))?;
                let url = resolve_artifact_url(raw_url, &base)
                    .map_err(|e| format!("svc.{id} 的 artifact.url：{e}"))?;
                (url, None, None)
            }
            "package" => {
                if art.url.is_some() {
                    return Err(format!("svc.{id}：artifact.source=package 时不能再给 url"));
                }
                let pkg = art
                    .package
                    .clone()
                    .ok_or_else(|| format!("svc.{id} 缺 artifact.package"))?;
                if !valid_svc_id(&pkg) {
                    return Err(format!("svc.{id} 的 artifact.package 非法：{pkg}"));
                }
                let path = art
                    .path
                    .clone()
                    .ok_or_else(|| format!("svc.{id} 缺 artifact.path"))?;
                if path.contains('\\')
                    || path.contains("..")
                    || path.starts_with('/')
                    || !path.starts_with("svc/")
                    || !path.ends_with(".exe")
                {
                    return Err(format!(
                        "svc.{id} 的 artifact.path 必须是 svc/<name>.exe（相对、无 ..）：{path}"
                    ));
                }
                (String::new(), Some(pkg), Some(path))
            }
            other => {
                return Err(format!(
                    "svc.{id} 的 artifact.source 只能是 remote / package：{other}"
                ));
            }
        };

        let sha = art.sha256.clone().unwrap_or_default().to_ascii_lowercase();
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("svc.{id} 的 artifact.sha256 必须是 64 位 hex"));
        }
        if let Some(size) = art.size {
            if size == 0 || size > MAX_ARTIFACT_BYTES {
                return Err(format!(
                    "svc.{id} 的 artifact.size 需在 1..{MAX_ARTIFACT_BYTES}"
                ));
            }
        }

        if raw.args.is_empty() {
            return Err(format!("svc.{id} 的 args 不能为空"));
        }
        let mut has_port = false;
        for a in &raw.args {
            if a.is_empty() || a.len() > MAX_SVC_ARG {
                return Err(format!("svc.{id} 的 args 有空项或单项过长"));
            }
            if a.contains("{port}") {
                has_port = true;
            }
            check_placeholders(a).map_err(|e| format!("svc.{id} 的 args：{e}"))?;
        }
        if !has_port {
            return Err(format!("svc.{id} 的 args 必须包含 {{port}}"));
        }

        let health = raw.health.clone().unwrap_or_default();
        if !valid_health(&health) {
            return Err(format!(
                "svc.{id} 的 health 需以 / 开头、无空白且不超过 {MAX_SVC_HEALTH} 字节"
            ));
        }

        let name = raw.name.clone().unwrap_or_else(|| id.clone());
        if name.trim().is_empty() || name.chars().count() > 64 {
            return Err(format!("svc.{id} 的 name 为空或过长"));
        }

        // v0.7：auth 只认 "none" / "shell"（缺省 none）；拼错就报错，别让应用静默回落。
        let auth = match raw.auth.as_deref().map(str::trim) {
            None | Some("") | Some("none") => crate::service::SvcAuth::None,
            Some("shell") => crate::service::SvcAuth::Shell,
            Some(other) => {
                return Err(format!(
                    "svc.{id} 的 auth 只能是 none / shell（收到 {other}）"
                ));
            }
        };

        let secrets = parse_secrets(&id, &raw.secrets)?;
        let cos_gateway = parse_cos_gateway(&id, raw.cos_gateway.as_ref())?;
        out.push(SvcDecl {
            id,
            name,
            artifact_url,
            artifact_package,
            artifact_path,
            artifact_app_private: false,
            artifact_sha256: sha,
            artifact_size: art.size,
            args: raw.args.clone(),
            health,
            start_on_open: raw.start_on_open,
            auth,
            secrets,
            cos_gateway,
        });
    }
    Ok(out)
}

/// 单个服务最多声明的凭据用途数。
pub const MAX_SVC_SECRETS: usize = 4;
/// 单个用途最多注入的环境量数。
pub const MAX_SECRET_ENV: usize = 8;

/// 解析并校验 `secrets`：purpose 是 slug、环境量名是大写蛇形、数量有上限。
///
/// 这里**只接受名字**（`access_key` / `secret_key` …），manifest 里写值一律当配置错误。
fn parse_secrets(
    svc_id: &str,
    raws: &[RawSecret],
) -> Result<Vec<crate::service::SvcSecret>, String> {
    if raws.len() > MAX_SVC_SECRETS {
        return Err(format!(
            "svc.{svc_id} 声明的凭据用途超过 {MAX_SVC_SECRETS} 个"
        ));
    }
    let mut out = Vec::with_capacity(raws.len());
    for r in raws {
        if r.prefix {
            return Err(format!(
                "svc.{svc_id} 的 secrets 不支持 prefix（只允许 cos_gateway 使用）"
            ));
        }
        let purpose = r.purpose.as_deref().unwrap_or("").trim().to_string();
        if purpose.is_empty()
            || purpose.len() > 32
            || !purpose
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        {
            return Err(format!(
                "svc.{svc_id} 的凭据 purpose 必须是 slug（小写字母/数字/-/_）"
            ));
        }
        if r.env.is_empty() || r.env.len() > MAX_SECRET_ENV {
            return Err(format!(
                "svc.{svc_id} 的凭据 {purpose} 需要 1..{MAX_SECRET_ENV} 个环境量名"
            ));
        }
        let mut env: Vec<(String, String)> = Vec::with_capacity(r.env.len());
        for (role, name) in &r.env {
            let role = role.trim().to_ascii_lowercase();
            if !matches!(
                role.as_str(),
                "access_key"
                    | "secret_key"
                    | "endpoint"
                    | "bucket"
                    | "region"
                    | "path_style"
                    | "driver"
            ) {
                return Err(format!(
                    "svc.{svc_id} 的凭据 {purpose} 里角色 {role:?} 不认识（只支持 access_key / secret_key / endpoint / bucket / region / path_style / driver）"
                ));
            }
            if !valid_env_name(name) {
                return Err(format!(
                    "svc.{svc_id} 的凭据 {purpose} 里环境量名不合法：{name:?}（大写字母/数字/_，以字母开头）"
                ));
            }
            env.push((role, name.clone()));
        }
        env.sort();
        env.dedup();
        if out
            .iter()
            .any(|s: &crate::service::SvcSecret| s.purpose == purpose)
        {
            return Err(format!("svc.{svc_id} 重复声明了凭据用途 {purpose}"));
        }
        out.push(crate::service::SvcSecret {
            purpose,
            env,
            prefix: false,
        });
    }
    Ok(out)
}

/// 解析服务侧 COS 网关声明。旧壳不认这个字段；新壳按它把默认连接注入服务。
fn parse_cos_gateway(
    svc_id: &str,
    raw: Option<&RawSecret>,
) -> Result<Option<crate::service::SvcSecret>, String> {
    let Some(r) = raw else {
        return Ok(None);
    };
    let purpose = r.purpose.as_deref().unwrap_or("").trim().to_string();
    if purpose.is_empty()
        || purpose.len() > 32
        || !purpose
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(format!(
            "svc.{svc_id} 的 cos_gateway purpose 必须是 slug（小写字母/数字/-/_）"
        ));
    }
    if r.env.is_empty() || r.env.len() > MAX_SECRET_ENV {
        return Err(format!(
            "svc.{svc_id} 的 cos_gateway {purpose} 需要 1..{MAX_SECRET_ENV} 个环境量名"
        ));
    }
    let mut env: Vec<(String, String)> = Vec::with_capacity(r.env.len());
    for (role, name) in &r.env {
        let role = role.trim().to_ascii_lowercase();
        if !matches!(
            role.as_str(),
            "access_key"
                | "secret_key"
                | "endpoint"
                | "bucket"
                | "region"
                | "path_style"
                | "driver"
        ) {
            return Err(format!(
                "svc.{svc_id} 的 cos_gateway 里角色 {role:?} 不认识（只支持 access_key / secret_key / endpoint / bucket / region / path_style / driver）"
            ));
        }
        if !valid_env_name(name) {
            return Err(format!(
                "svc.{svc_id} 的 cos_gateway 里环境量名不合法：{name:?}（大写字母/数字/_，以字母开头）"
            ));
        }
        env.push((role, name.clone()));
    }
    env.sort();
    env.dedup();
    if !env.iter().any(|(role, _)| role == "endpoint") {
        return Err(format!(
            "svc.{svc_id} 的 cos_gateway 必须声明 endpoint 角色"
        ));
    }
    Ok(Some(crate::service::SvcSecret {
        purpose,
        env,
        prefix: r.prefix,
    }))
}

/// 环境量名：大写字母开头，只含大写字母/数字/_，≤64。
fn valid_env_name(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() || b.len() > 64 || !b[0].is_ascii_uppercase() {
        return false;
    }
    b[1..]
        .iter()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
}

fn valid_svc_id(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 2 || b.len() > 32 || !b[0].is_ascii_lowercase() {
        return false;
    }
    b[1..]
        .iter()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || *c == b'-')
}

fn valid_health(s: &str) -> bool {
    s.starts_with('/')
        && s.len() <= MAX_SVC_HEALTH
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// 占位符只认 `{port}` 与 `{appdata}`；出现别的就是声明写错了。
fn check_placeholders(arg: &str) -> Result<(), String> {
    let mut rest = arg;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        let j = after
            .find('}')
            .ok_or_else(|| "占位符没有闭合".to_string())?;
        let name = &after[..j];
        if name != "port" && name != "appdata" && name != "origin" {
            return Err(format!(
                "未知占位符 {{{name}}}（只支持 {{port}} / {{appdata}} / {{origin}}）"
            ));
        }
        rest = &after[j + 1..];
    }
    if rest.contains('}') {
        return Err("多余的 }".to_string());
    }
    Ok(())
}

/// artifact 必须与 manifest 同 origin：`/x` 形式的同源绝对路径，或同源绝对 URL。
fn resolve_artifact_url(raw: &str, base: &Url) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("为空".into());
    }
    let url = if raw.starts_with('/') {
        base.join(raw).map_err(|e| e.to_string())?
    } else {
        Url::parse(raw).map_err(|_| "必须是 / 开头的同源路径或完整 URL".to_string())?
    };
    if url.origin() != base.origin() {
        return Err(format!(
            "必须与 manifest 同 origin（{}）",
            base.origin().ascii_serialization()
        ));
    }
    let loopback = matches!(
        url.host_str(),
        Some("127.0.0.1") | Some("localhost") | Some("::1")
    );
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err("只允许 https（loopback origin 可用 http）".into());
    }
    Ok(url.to_string())
}

/// 下载图标字节。
pub fn fetch_bytes(url: &str) -> Option<(Vec<u8>, String)> {
    let res = agent().get(url).call().ok()?;
    let ct = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut body = res.into_body();
    let bytes = body
        .with_config()
        .limit(MAX_ICON_BYTES)
        .read_to_vec()
        .ok()?;
    if bytes.is_empty() {
        return None;
    }
    let ext = if ct.contains("png") {
        "png"
    } else if ct.contains("svg") {
        "svg"
    } else if ct.contains("webp") {
        "webp"
    } else if ct.contains("jpeg") || ct.contains("jpg") {
        "jpg"
    } else if ct.contains("x-icon") || ct.contains("ico") {
        "ico"
    } else {
        // 依 URL 后缀
        match url
            .rsplit('.')
            .next()
            .unwrap_or("")
            .split('?')
            .next()
            .unwrap_or("")
        {
            "png" => "png",
            "svg" => "svg",
            "webp" => "webp",
            "jpg" | "jpeg" => "jpg",
            "ico" => "ico",
            _ => "png",
        }
    };
    Some((bytes, ext.to_string()))
}

/// 共享插件自声明的本机服务（`plugin.json` 的 `service` 块）。
///
/// 与 manifest 声明等价，区别只有一个：artifact 来自**包内**（`svc/<name>.exe`），
/// 由壳在读取时计算 sha256 并写进 approval——文件一变就必须重新确认。
/// 这样非官方插件不必把自己的程序 id 写进公开的应用 manifest。
#[derive(Debug, Deserialize)]
struct RawPluginService {
    id: Option<String>,
    name: Option<String>,
    /// 包内相对路径，必须形如 `svc/<name>.exe`。
    artifact: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    health: Option<String>,
}

pub fn parse_plugin_service(
    plugin_json: &str,
    package_id: &str,
    exe_sha256: &str,
) -> Result<Option<SvcDecl>, String> {
    let raw: PluginManifestProbe =
        serde_json::from_str(plugin_json).map_err(|e| format!("plugin.json 不是合法 JSON：{e}"))?;
    let Some(svc) = raw.service else {
        return Ok(None);
    };
    let id = svc.id.clone().unwrap_or_default();
    if !valid_svc_id(&id) {
        return Err(format!("service.id 非法：{id}"));
    }
    let path = svc.artifact.clone().unwrap_or_default();
    if path.contains('\\')
        || path.contains("..")
        || path.starts_with('/')
        || !path.starts_with("svc/")
        || !path.ends_with(".exe")
    {
        return Err(format!("service.artifact 必须是 svc/<name>.exe：{path}"));
    }
    if svc.args.is_empty() {
        return Err(format!("service.{id} 的 args 不能为空"));
    }
    let mut has_port = false;
    for a in &svc.args {
        if a.is_empty() || a.len() > MAX_SVC_ARG {
            return Err(format!("service.{id} 的 args 有空项或过长"));
        }
        if a.contains("{port}") {
            has_port = true;
        }
        check_placeholders(a).map_err(|e| format!("service.{id} 的 args：{e}"))?;
    }
    if !has_port {
        return Err(format!("service.{id} 的 args 必须包含 {{port}}"));
    }
    let health = svc.health.clone().unwrap_or_default();
    if !valid_health(&health) {
        return Err(format!("service.{id} 的 health 不合法"));
    }
    let name = svc.name.clone().unwrap_or_else(|| id.clone());
    Ok(Some(SvcDecl {
        id,
        name,
        artifact_url: String::new(),
        artifact_package: Some(package_id.to_string()),
        artifact_path: Some(path),
        artifact_app_private: false,
        artifact_sha256: exe_sha256.to_ascii_lowercase(),
        artifact_size: None,
        args: svc.args,
        health,
        start_on_open: true,
        // v0.7 的壳会话目前只由 manifest 的 `x_shell.svc[].auth` 声明；包内 service 块沿用老行为。
        auth: crate::service::SvcAuth::None,
        secrets: Vec::new(),
        cos_gateway: None,
    }))
}

#[derive(Debug, Deserialize)]
struct PluginManifestProbe {
    #[serde(default)]
    service: Option<RawPluginService>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare_handles_numeric_parts() {
        assert!(version_ge("0.1", "0.1"));
        assert!(version_ge("0.2", "0.1"));
        assert!(version_ge("1.0.0", "0.9.9"));
        assert!(version_ge("0.10", "0.9"));
        assert!(!version_ge("0.1", "0.2"));
        assert!(!version_ge("1.0", "1.0.1"));
    }

    #[test]
    fn discovers_manifest_link_in_html() {
        assert_eq!(
            find_manifest_link("<head><link rel=\"manifest\" href=\"/app.webmanifest\"></head>")
                .as_deref(),
            Some("/app.webmanifest")
        );
        assert_eq!(
            find_manifest_link("<link rel='manifest' href='m.json'>").as_deref(),
            Some("m.json")
        );
        assert_eq!(
            find_manifest_link("<link rel=manifest href=https://cdn.example/m.webmanifest>")
                .as_deref(),
            Some("https://cdn.example/m.webmanifest")
        );
        assert_eq!(
            find_manifest_link("<html><body>no manifest</body></html>"),
            None
        );
    }

    #[test]
    fn picks_largest_sized_icon_and_falls_back_to_any() {
        let base = Url::parse("http://127.0.0.1:8787/app/").unwrap();

        // 只声明一张 SVG（`sizes: "any"`）：尺寸不可比，但单一候选必须兜底，
        // 否则整张图标被丢掉，壳里退化成「窗口」占位。
        let m: RawManifest = serde_json::from_str(
            r#"{"icons":[{"src":"./icon.svg","sizes":"any","type":"image/svg+xml","purpose":"any"}]}"#,
        )
        .unwrap();
        assert_eq!(
            pick_icon(&m, &base).as_deref(),
            Some("http://127.0.0.1:8787/app/icon.svg")
        );

        // 有带尺寸的候选时按尺寸取最大，`any` 不参与抢位。
        let m: RawManifest = serde_json::from_str(
            r#"{"icons":[
                {"src":"icon.svg","sizes":"any","type":"image/svg+xml"},
                {"src":"icon-192.png","sizes":"192x192","type":"image/png"},
                {"src":"icon-512.png","sizes":"512x512","type":"image/png"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(
            pick_icon(&m, &base).as_deref(),
            Some("http://127.0.0.1:8787/app/icon-512.png")
        );

        // 缺 src、URL 非法的条目跳过，不影响后面的候选。
        let m: RawManifest = serde_json::from_str(
            r#"{"icons":[{"sizes":"192x192"},{"src":"http://[::"},{"src":"icon-256.png","sizes":"256x256"}]}"#,
        )
        .unwrap();
        assert_eq!(
            pick_icon(&m, &base).as_deref(),
            Some("http://127.0.0.1:8787/app/icon-256.png")
        );

        // 没有 icons 就没有图标。
        let m: RawManifest = serde_json::from_str(r#"{"name":"x"}"#).unwrap();
        assert_eq!(pick_icon(&m, &base), None);
    }

    #[test]
    fn net_hosts_are_validated_and_normalized() {
        let m: RawManifest = serde_json::from_str(
            r#"{"x_shell":{"permissions":["net.download"],"net":{"hosts":["EXAMPLE.com","*.cdn.example"]}}}"#,
        )
        .unwrap();
        assert_eq!(
            parse_net_hosts(m.x_shell.as_ref()).unwrap(),
            vec!["example.com".to_string(), "*.cdn.example".to_string()]
        );

        for bad in [
            r#"{"x_shell":{"net":{"hosts":["http://x"]}}}"#,
            r#"{"x_shell":{"net":{"hosts":["1.2.3.4"]}}}"#,
            r#"{"x_shell":{"net":{"hosts":["localhost"]}}}"#,
        ] {
            let m: RawManifest = serde_json::from_str(bad).unwrap();
            assert!(
                parse_net_hosts(m.x_shell.as_ref()).is_err(),
                "应拒绝: {bad}"
            );
        }

        let many: String = (0..21)
            .map(|i| format!("\"h{i}.example\""))
            .collect::<Vec<_>>()
            .join(",");
        let json = format!(r#"{{"x_shell":{{"net":{{"hosts":[{many}]}}}}}}"#);
        let m: RawManifest = serde_json::from_str(&json).unwrap();
        assert!(parse_net_hosts(m.x_shell.as_ref()).is_err());
    }

    #[test]
    fn short_name_is_trimmed_and_blank_is_ignored() {
        assert_eq!(normalize_short_name(Some("  XUI ")).as_deref(), Some("XUI"));
        assert_eq!(normalize_short_name(Some("   ")), None);
        assert_eq!(normalize_short_name(Some("")), None);
        assert_eq!(normalize_short_name(None), None);
    }

    #[test]
    fn input_url_is_normalized() {
        assert_eq!(
            normalize_input_url("example.com").unwrap(),
            "https://example.com/"
        );
        assert_eq!(
            normalize_input_url("  http://127.0.0.1:8787/app  ").unwrap(),
            "http://127.0.0.1:8787/app"
        );
        assert!(normalize_input_url("   ").is_err());
        assert!(normalize_input_url("ftp://example.com").is_err());
        assert!(normalize_input_url("file:///C:/x").is_err());
    }

    fn svc_json(fields: &str) -> String {
        format!(r#"{{"x_shell":{{"svc":[{fields}]}}}}"#)
    }

    fn good_svc() -> String {
        r#"{"id":"xdrive","name":"XDrive Server",
            "artifact":{"url":"/plugin/xdrive-server.exe","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":9879552},
            "args":["-addr","127.0.0.1:{port}","-data","{appdata}/xdrive"],
            "health":"/api/healthz"}"#
            .to_string()
    }

    #[test]
    fn svc_declarations_are_parsed_and_artifact_is_origin_anchored() {
        let snapshot = svc_json(&good_svc());
        let decls = parse_declarations(&snapshot, "https://netdisk.xiaochengxu.dev").unwrap();
        assert_eq!(decls.len(), 1);
        let d = &decls[0];
        assert_eq!(d.id, "xdrive");
        assert_eq!(d.name, "XDrive Server");
        assert_eq!(
            d.artifact_url,
            "https://netdisk.xiaochengxu.dev/plugin/xdrive-server.exe"
        );
        assert_eq!(d.artifact_size, Some(9879552));
        assert_eq!(d.health, "/api/healthz");
        assert!(d.start_on_open);
        assert!(d.args.iter().any(|a| a.contains("{port}")));
        assert_eq!(d.auth, crate::service::SvcAuth::None, "缺省鉴权模式是 none");
    }

    #[test]
    fn svc_auth_shell_is_parsed_and_unknown_is_rejected() {
        let json = good_svc().replace(
            r#""health":"/api/healthz""#,
            r#""health":"/api/healthz","auth":"shell""#,
        );
        let decls =
            parse_declarations(&svc_json(&json), "https://netdisk.xiaochengxu.dev").unwrap();
        assert_eq!(decls[0].auth, crate::service::SvcAuth::Shell);

        let bad = good_svc().replace(
            r#""health":"/api/healthz""#,
            r#""health":"/api/healthz","auth":"shell-ish""#,
        );
        assert!(
            parse_declarations(&svc_json(&bad), "https://netdisk.xiaochengxu.dev").is_err(),
            "auth 只认 none / shell，拼错必须报错"
        );

        let explicit_none = good_svc().replace(
            r#""health":"/api/healthz""#,
            r#""health":"/api/healthz","auth":"none""#,
        );
        let decls =
            parse_declarations(&svc_json(&explicit_none), "https://netdisk.xiaochengxu.dev")
                .unwrap();
        assert_eq!(decls[0].auth, crate::service::SvcAuth::None);
    }

    #[test]
    fn svc_secrets_are_parsed_and_values_are_rejected() {
        // 正常声明：purpose + 环境量名（只有名字）
        let secrets_decl = concat!(
            r#""health":"/api/healthz","auth":"shell","#,
            r#""secrets":[{"purpose":"storage","#,
            r#""env":{"access_key":"XDRIVE_S3_ACCESS_KEY","secret_key":"XDRIVE_S3_SECRET_KEY"}}]"#
        );
        let ok = good_svc().replace(r#""health":"/api/healthz""#, secrets_decl);
        let decls = parse_declarations(&svc_json(&ok), "https://netdisk.xiaochengxu.dev").unwrap();
        assert_eq!(decls[0].secrets.len(), 1);
        assert_eq!(decls[0].secrets[0].purpose, "storage");
        assert_eq!(
            decls[0].secrets[0].env,
            vec![
                ("access_key".to_string(), "XDRIVE_S3_ACCESS_KEY".to_string()),
                ("secret_key".to_string(), "XDRIVE_S3_SECRET_KEY".to_string())
            ],
            "角色要排好序（hash 才稳定）"
        );

        // 环境量名写错（小写/带值的样子）必须报错
        for bad_env in ["access_key", "1BAD", "A B"] {
            let bad = good_svc().replace(
                r#""health":"/api/healthz""#,
                &format!(
                    r#""health":"/api/healthz","secrets":[{{"purpose":"storage","env":{{"access_key":"{bad_env}"}}}}]"#
                ),
            );
            assert!(
                parse_declarations(&svc_json(&bad), "https://netdisk.xiaochengxu.dev").is_err(),
                "环境量名 {bad_env:?} 应被拒绝"
            );
        }

        // purpose 不是 slug 也要拒绝
        let bad_purpose = good_svc().replace(
            r#""health":"/api/healthz""#,
            r#""health":"/api/healthz","secrets":[{"purpose":"Storage Key","env":{"A_KEY":"X"}}]"#,
        );
        assert!(
            parse_declarations(&svc_json(&bad_purpose), "https://netdisk.xiaochengxu.dev").is_err()
        );

        // 重复 purpose 拒绝
        let dup = good_svc().replace(
            r#""health":"/api/healthz""#,
            r#""health":"/api/healthz","secrets":[{"purpose":"storage","env":{"A":"X"}},{"purpose":"storage","env":{"B":"Y"}}]"#,
        );
        assert!(parse_declarations(&svc_json(&dup), "https://netdisk.xiaochengxu.dev").is_err());
    }

    #[test]
    fn svc_spec_hash_changes_with_secrets() {
        use crate::service::{Spec, SvcAuth, SvcSecret};
        let base = Spec {
            id: "xdrive".into(),
            exe: "C:/x.exe".into(),
            args: vec!["{port}".into()],
            health: "/h".into(),
            auth: SvcAuth::Shell,
            secrets: Vec::new(),
            cos_gateway: None,
            artifact_sha256: None,
            cwd: None,
        };
        let mut with = base.clone();
        with.secrets = vec![SvcSecret {
            purpose: "storage".into(),
            env: vec![("access_key".to_string(), "XDRIVE_S3_ACCESS_KEY".to_string())],
            prefix: false,
        }];
        assert_ne!(base.hash(), with.hash(), "多声明一个用途必须换 hash");
        let mut renamed = with.clone();
        renamed.secrets[0].env = vec![("access_key".to_string(), "OTHER_KEY".to_string())];
        assert_ne!(with.hash(), renamed.hash(), "换环境量名也要换 hash");
        let mut gateway = base.clone();
        gateway.cos_gateway = Some(SvcSecret {
            purpose: "storage".into(),
            env: vec![("endpoint".to_string(), "XDRIVE_S3_ENDPOINT".to_string())],
            prefix: false,
        });
        let mut prefixed = gateway.clone();
        prefixed.cos_gateway.as_mut().unwrap().prefix = true;
        assert_ne!(gateway.hash(), prefixed.hash(), "启用前缀也要换 hash");
    }

    #[test]
    fn svc_cos_gateway_replaces_same_purpose_secret() {
        let decl = concat!(
            r#""health":"/api/healthz","auth":"shell","#,
            r#""secrets":[{"purpose":"storage","env":{"access_key":"XDRIVE_S3_ACCESS_KEY","secret_key":"XDRIVE_S3_SECRET_KEY"}}],"#,
            r#""cos_gateway":{"purpose":"storage","prefix":true,"env":{"endpoint":"XDRIVE_S3_ENDPOINT","bucket":"XDRIVE_S3_BUCKET"}}"#
        );
        let ok = good_svc().replace(r#""health":"/api/healthz""#, decl);
        let decls = parse_declarations(&svc_json(&ok), "https://netdisk.xiaochengxu.dev").unwrap();
        let gateway = decls[0].cos_gateway.as_ref().unwrap();
        assert_eq!(gateway.purpose, "storage");
        assert!(gateway.prefix);
        assert_eq!(
            gateway.env,
            vec![
                ("bucket".to_string(), "XDRIVE_S3_BUCKET".to_string()),
                ("endpoint".to_string(), "XDRIVE_S3_ENDPOINT".to_string())
            ]
        );
        let effective = decls[0].effective_secrets();
        assert_eq!(effective.len(), 1);
        assert!(effective[0].1);
    }

    #[test]
    fn svc_artifact_allows_http_only_on_loopback_origin() {
        let snapshot = svc_json(&good_svc());
        let decls = parse_declarations(&snapshot, "http://127.0.0.1:8789").unwrap();
        assert_eq!(
            decls[0].artifact_url,
            "http://127.0.0.1:8789/plugin/xdrive-server.exe"
        );
    }

    #[test]
    fn svc_declarations_reject_bad_shapes() {
        let cases = [
            // 缺 {port} 占位
            r#"{"id":"xdrive","artifact":{"url":"/p.exe","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"args":["-addr","127.0.0.1"],"health":"/h"}"#,
            // 未知占位符
            r#"{"id":"xdrive","artifact":{"url":"/p.exe","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"args":["-addr","127.0.0.1:{port}","--x","{home}"],"health":"/h"}"#,
            // sha256 非 64 位
            r#"{"id":"xdrive","artifact":{"url":"/p.exe","sha256":"abc"},"args":["-a","{port}"],"health":"/h"}"#,
            // 跨 origin
            r#"{"id":"xdrive","artifact":{"url":"https://evil.example/p.exe","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"args":["-a","{port}"],"health":"/h"}"#,
            // id 形状
            r#"{"id":"XDrive","artifact":{"url":"/p.exe","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"args":["-a","{port}"],"health":"/h"}"#,
            // health 不以 / 开头
            r#"{"id":"xdrive","artifact":{"url":"/p.exe","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"args":["-a","{port}"],"health":"healthz"}"#,
            // args 为空
            r#"{"id":"xdrive","artifact":{"url":"/p.exe","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"args":[],"health":"/h"}"#,
            // size 超限
            r#"{"id":"xdrive","artifact":{"url":"/p.exe","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":67108865},"args":["-a","{port}"],"health":"/h"}"#,
        ];
        for case in cases {
            let snapshot = svc_json(case);
            assert!(
                parse_declarations(&snapshot, "https://netdisk.xiaochengxu.dev").is_err(),
                "应拒绝: {case}"
            );
        }
    }

    #[test]
    fn svc_artifact_can_come_from_a_shared_package() {
        let case = r#"{"id":"gomusicdl-engine","name":"G",
            "artifact":{"source":"package","package":"gomusicdl","path":"svc/engine.exe",
                        "sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
            "args":["web","-p","{port}","--base-path","/music"],"health":"/music/health"}"#;
        let decls =
            parse_declarations(&svc_json(case), "https://music-player.xiaochengxu.dev").unwrap();
        assert_eq!(decls[0].artifact_package.as_deref(), Some("gomusicdl"));
        assert_eq!(decls[0].artifact_path.as_deref(), Some("svc/engine.exe"));
        assert!(decls[0].artifact_url.is_empty(), "随包程序没有 URL");
    }

    #[test]
    fn svc_package_artifact_rejects_bad_shapes() {
        let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let cases = [
            // 同时给 url 与 package
            format!(
                r#"{{"id":"s1","artifact":{{"source":"package","package":"p","path":"svc/e.exe","url":"/e.exe","sha256":"{sha}"}},"args":["-p","{{port}}"],"health":"/h"}}"#
            ),
            // path 不在 svc/ 下
            format!(
                r#"{{"id":"s1","artifact":{{"source":"package","package":"p","path":"e.exe","sha256":"{sha}"}},"args":["-p","{{port}}"],"health":"/h"}}"#
            ),
            // path 带 ..
            format!(
                r#"{{"id":"s1","artifact":{{"source":"package","package":"p","path":"svc/../e.exe","sha256":"{sha}"}},"args":["-p","{{port}}"],"health":"/h"}}"#
            ),
            // package id 非法
            format!(
                r#"{{"id":"s1","artifact":{{"source":"package","package":"Bad Id","path":"svc/e.exe","sha256":"{sha}"}},"args":["-p","{{port}}"],"health":"/h"}}"#
            ),
            // 未知 source
            format!(
                r#"{{"id":"s1","artifact":{{"source":"usb","package":"p","path":"svc/e.exe","sha256":"{sha}"}},"args":["-p","{{port}}"],"health":"/h"}}"#
            ),
        ];
        for case in cases {
            let snapshot = svc_json(&case);
            assert!(
                parse_declarations(&snapshot, "https://netdisk.xiaochengxu.dev").is_err(),
                "应拒绝: {case}"
            );
        }
    }

    #[test]
    fn plugin_service_block_is_parsed_as_package_artifact() {
        let js = r#"{"id":"gomusicdl","service":{"id":"gomusicdl-engine","artifact":"svc/engine.exe",
            "args":["web","-p","{port}","--base-path","/music"],"health":"/music/health"}}"#;
        let sha = "b".repeat(64);
        let d = parse_plugin_service(js, "gomusicdl", &sha)
            .unwrap()
            .expect("应解析出服务");
        assert_eq!(d.id, "gomusicdl-engine");
        assert_eq!(d.artifact_package.as_deref(), Some("gomusicdl"));
        assert_eq!(d.artifact_path.as_deref(), Some("svc/engine.exe"));
        assert_eq!(d.artifact_sha256, sha);
        assert!(d.artifact_url.is_empty());
    }

    #[test]
    fn plugin_service_is_optional() {
        let js = r#"{"id":"x","name":"X"}"#;
        assert!(
            parse_plugin_service(js, "x", &"c".repeat(64))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn plugin_service_rejects_bad_shapes() {
        let sha = "d".repeat(64);
        let cases = [
            // artifact 不在 svc/ 下
            r#"{"service":{"id":"e","artifact":"engine.exe","args":["-p","{port}"],"health":"/h"}}"#,
            // artifact 带 ..
            r#"{"service":{"id":"e","artifact":"svc/../e.exe","args":["-p","{port}"],"health":"/h"}}"#,
            // 缺 {port}
            r#"{"service":{"id":"e","artifact":"svc/e.exe","args":["-p"],"health":"/h"}}"#,
            // 未知占位符
            r#"{"service":{"id":"e","artifact":"svc/e.exe","args":["-p","{port}","{home}"],"health":"/h"}}"#,
            // id 非法
            r#"{"service":{"id":"E","artifact":"svc/e.exe","args":["-p","{port}"],"health":"/h"}}"#,
            // health 不以 / 开头
            r#"{"service":{"id":"e","artifact":"svc/e.exe","args":["-p","{port}"],"health":"h"}}"#,
        ];
        for case in cases {
            assert!(
                parse_plugin_service(case, "pkg", &sha).is_err(),
                "应拒绝: {case}"
            );
        }
    }

    #[test]
    fn svc_ids_must_be_unique() {
        let one = good_svc();
        let snapshot = svc_json(&format!("{one},{one}"));
        assert!(parse_declarations(&snapshot, "https://netdisk.xiaochengxu.dev").is_err());
    }
}
