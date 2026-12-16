//! 桥 / IPC 协议（§8）。
//!
//! 通道选型：WebView2 WebMessage（`window.chrome.webview.postMessage`），进程内、**不开网络端口**。
//! wry 会注入 `window.ipc.postMessage`，我们在页面文档开始时再包一层 `window.__XSHELL__`。
//!
//! 安全前提（§7.2）：宿主注入脚本运行在页面**主世界**。因此"桥只对已注册 origin 可用"
//! 完全依赖 `core` 中的 origin 校验，不能寄望于运行环境隔离。

use serde_json::Value;

use crate::capability::CapError;

/// 注入到 App 窗口的桥引导脚本（携带本次窗口的 `session_token`）。
///
/// `token` 会以字符串字面量嵌入；调用方保证其为高熵随机串（无引号/反斜杠等）。
pub fn app_bootstrap_js(
    token: &str,
    frameless: bool,
    window_id: &str,
    config: Option<&Value>,
) -> String {
    let config_expr = config
        .and_then(|c| serde_json::to_string(c).ok())
        .map(|json| format!("JSON.parse({})", js_str_lit(&json)))
        .unwrap_or_else(|| "null".into());
    format!(
        r#"(function () {{
  // WebView2 会把初始化脚本注入所有子框架（含跨源 iframe）；桥只应存在主框架（§8.1）。
  // 这里用 JS 层判据兜底，避免第三方 iframe 拿到桥入口。
  try {{ if (window.top !== window.self) {{ return; }} }} catch (e) {{ return; }}
  if (window.__XSHELL__) {{ return; }}
  var TOKEN = {token_lit};
  // App 固定配置（<AppData>/config.json）：文档开始时同步注入，App 可直接读。
  var CONFIG = {config_expr};
  var seq = 0;
  var pending = Object.create(null);
  function deliver(id, ok, data, code, msg) {{
    var p = pending[id];
    if (!p) {{ return; }}
    delete pending[id];
    if (ok) {{ p.resolve(data); }}
    else {{
      var err = {{ code: code || 'EIO', message: msg || '' }};
      if (data != null) {{ err.data = data; }}
      p.reject(err);
    }}
  }}
  var api = {{
    version: {version_lit},
    platform: 'windows',
    config: CONFIG,
    chrome: {{ frameless: {frameless_lit}, window_id: {window_lit}, controls: ['minimize', 'toggle_maximize', 'close', 'start_drag', 'start_resize'] }},
    call: function (cap, args) {{
      return new Promise(function (resolve, reject) {{
        var id = 'c' + (++seq) + '_' + Math.random().toString(36).slice(2);
        pending[id] = {{ resolve: resolve, reject: reject }};
        try {{
          window.ipc.postMessage(JSON.stringify({{ __xshell__: 1, id: id, token: TOKEN, cap: cap, args: args || {{}} }}));
        }} catch (e) {{
          delete pending[id];
          reject({{ code: 'EIO', message: String(e) }});
        }}
      }});
    }},
    _resolve: deliver
  }};
  try {{
    Object.defineProperty(window, '__XSHELL__', {{ value: Object.freeze(api), writable: false, configurable: false, enumerable: false }});
  }} catch (e) {{
    window.__XSHELL__ = api;
  }}
  // 壳 → App 事件通道（R5 ev.publish / R10 hotkey）：应用自行赋值，壳用 evaluate_script 调用。
  // 必须可写，否则应用订阅会抛 TypeError。
  try {{
    Object.defineProperty(window, '__XSHELL_EV__', {{
      value: window.__XSHELL_EV__,
      writable: true,
      configurable: true,
      enumerable: false
    }});
  }} catch (e) {{}}
}})();"#,
        token_lit = js_str_lit(token),
        version_lit = js_str_lit(crate::model::SHELL_VERSION),
        frameless_lit = frameless,
        window_lit = js_str_lit(window_id),
    )
}

/// 注入到壳本地页（面板 / 安装 / 权限页）的宿主脚本。
///
/// 壳页面是**受信**的，命令直接进入内核（与 App 的桥分开两条入口，避免混淆）。
pub fn shell_host_js() -> &'static str {
    r#"(function () {
  try { if (window.top !== window.self) { return; } } catch (e) { return; }
  if (window.xshellHost) { return; }
  var seq = 0;
  var pending = Object.create(null);
  var api = {
    call: function (cmd, args) {
      return new Promise(function (resolve, reject) {
        var id = 's' + (++seq);
        pending[id] = { resolve: resolve, reject: reject };
        try {
          window.ipc.postMessage(JSON.stringify({ __xshell_shell__: 1, id: id, cmd: cmd, args: args || {} }));
        } catch (e) {
          delete pending[id];
          reject({ code: 'EIO', message: String(e) });
        }
      });
    },
    _resolve: function (id, ok, data, code, msg) {
      var p = pending[id];
      if (!p) { return; }
      delete pending[id];
      if (ok) { p.resolve(data); } else { p.reject({ code: code || 'EIO', message: msg || '' }); }
    }
  };
  Object.defineProperty(window, 'xshellHost', { value: Object.freeze(api), writable: false, configurable: false, enumerable: false });
})();"#
}

/// App 侧桥调用的信封。
#[derive(Debug)]
pub struct AppEnvelope {
    pub id: String,
    pub token: String,
    pub cap: String,
    pub args: Value,
}

/// 壳页面命令的信封。
#[derive(Debug)]
pub struct ShellEnvelope {
    pub id: String,
    pub cmd: String,
    pub args: Value,
}

/// 解析 App 桥消息。
pub fn parse_app(payload: &str) -> Option<AppEnvelope> {
    let v: Value = serde_json::from_str(payload).ok()?;
    if v.get("__xshell__")?.as_i64()? != 1 {
        return None;
    }
    Some(AppEnvelope {
        id: v.get("id")?.as_str()?.to_string(),
        token: v.get("token")?.as_str()?.to_string(),
        cap: v.get("cap")?.as_str()?.to_string(),
        args: v
            .get("args")
            .cloned()
            .unwrap_or(Value::Object(Default::default())),
    })
}

/// 解析壳页面命令。
pub fn parse_shell(payload: &str) -> Option<ShellEnvelope> {
    let v: Value = serde_json::from_str(payload).ok()?;
    if v.get("__xshell_shell__")?.as_i64()? != 1 {
        return None;
    }
    Some(ShellEnvelope {
        id: v.get("id")?.as_str()?.to_string(),
        cmd: v.get("cmd")?.as_str()?.to_string(),
        args: v
            .get("args")
            .cloned()
            .unwrap_or(Value::Object(Default::default())),
    })
}

/// 生成回传 App 调用结果的 `evaluate_script` 语句。
pub fn app_result_js(id: &str, r: &Result<Value, CapError>) -> String {
    match r {
        Ok(data) => format!(
            "window.__XSHELL__ && window.__XSHELL__._resolve({}, true, {}, '', '');",
            js_str_lit(id),
            serde_json::to_string(data).unwrap_or_else(|_| "null".into())
        ),
        Err(e) => format!(
            "window.__XSHELL__ && window.__XSHELL__._resolve({}, false, {}, {}, {});",
            js_str_lit(id),
            serde_json::to_string(&e.data).unwrap_or_else(|_| "null".into()),
            js_str_lit(e.code),
            js_str_lit(&e.msg)
        ),
    }
}

/// 生成壳 → App 事件投递语句（R5 `ev.publish` / R10 `hotkey`）。
///
/// 页面侧约定 `window.__XSHELL_EV__(topic, data, meta)`；未订阅时是空操作。
pub fn event_js(topic: &str, data: &Value, meta: &Value) -> String {
    format!(
        "window.__XSHELL_EV__ && window.__XSHELL_EV__({}, {}, {});",
        js_str_lit(topic),
        serde_json::to_string(data).unwrap_or_else(|_| "null".into()),
        serde_json::to_string(meta).unwrap_or_else(|_| "null".into()),
    )
}

/// 生成回传壳页面命令结果的 `evaluate_script` 语句。
pub fn shell_result_js(id: &str, r: &Result<Value, CapError>) -> String {
    match r {
        Ok(data) => format!(
            "window.xshellHost && window.xshellHost._resolve({}, true, {}, '', '');",
            js_str_lit(id),
            serde_json::to_string(data).unwrap_or_else(|_| "null".into())
        ),
        Err(e) => format!(
            "window.xshellHost && window.xshellHost._resolve({}, false, null, {}, {});",
            js_str_lit(id),
            js_str_lit(e.code),
            js_str_lit(&e.msg)
        ),
    }
}

/// 把 Rust 字符串转成 JS 字符串字面量（复用 JSON 转义，JSON 是 JS 的子集）。
fn js_str_lit(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bootstrap_injects_app_config() {
        let js = app_bootstrap_js(
            "token-123",
            false,
            "main",
            Some(&json!({ "schemaVersion": 1, "app": { "x": 1 } })),
        );
        assert!(js.contains("var CONFIG = JSON.parse("));
        assert!(js.contains("config: CONFIG"));
        assert!(js.contains("schemaVersion"));
    }

    #[test]
    fn bootstrap_uses_null_without_config() {
        let js = app_bootstrap_js("token-123", false, "main", None);
        assert!(js.contains("var CONFIG = null;"));
    }
}
