# v0.8：插件管理面 + 机器级凭据档案（A+B 已实现）

## 做了什么

- **A 插件管理面**：面板应用菜单新增「插件…」，弹窗显示 状态/鉴权/是否确认参数/最近失败原因，
  按钮：启动、重启、停止、清除确认、看凭据绑定；壳菜单新增「凭据档案…」。
  新增面板 IPC：`apps.svc_state|svc_start|svc_stop|svc_restart|svc_forget|svc_open_data`。
- **B 凭据档案**：`<DataRoot>/secrets/profiles.json`（只存名字 + allowed_apps + app_id，
  原子写 0600）；`secrets.list|upsert|test|remove|bind|unbind`；
  `src/credstore.rs` 用 `#[link(advapi32)] CredReadW` 读通用凭据（裸 UTF-8 与 UTF-16LE 都认）；
  manifest 新增 `x_shell.svc[].secrets[{purpose, env:{角色→环境量名}}]`；
  启动插件时壳读值 → 注入 `XSHELL_SECRET_PURPOSES` + **stdin 一行 JSON**（不进 argv/env/日志）；
  fail-closed：没选档案 / 档案不存在 / 未授权 / 读不出来 → 不启动并给明确原因；
  DB v6 新增 `svc_secrets(app_id,purpose,profile_id)` 引用表 + `secret.read` 审计。

## 关键取舍

- 值走 stdin 而不是环境变量：环境变量同用户可读、易进崩溃转储；stdin 一次性、读完即关。
- `SpawnSecrets` 不实现 Debug（只打印用途名与行数），防止被日志打出来。
- 先不把 `SpawnSecrets` 放进 `Spec`：Spec 会进 Debug/审计/hash。

## 验证

- `cargo test`：228 个全绿（新增 manifest secrets 解析/拒绝、hash 随 secrets 变化、db 引用表、
  凭据档案存取、split_pair 各形态、缺失目标 fail-closed）。
- `cargo fmt --check` / `clippy` / `tools/check-exe.ps1` 通过；exe 0.8.0。
- 真机：面板「插件…」与「凭据档案…」可见可用（见下轮验收）。

## 还没做

- C：云匣 0.4.0 的 `/api/storage` + 存储设置页（引用档案、选桶、自动 region、建议桶名）。
- 面板的凭据档案尚未接入"引用计数一键重启相关插件"。