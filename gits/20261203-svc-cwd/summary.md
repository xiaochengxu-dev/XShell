# 修复：服务子进程工作目录（summary）

- logid: `20261203-svc-cwd`
- 时间: 2026-12-03 (Asia/Shanghai)
- 目标: 修掉「壳托管的本机服务（go-music-dl 引擎）启动即失败」——根因不是插件，是壳没给子进程设 CWD。

## 故障现象

用户在音匣里点「本地引擎 → 启动」，15 秒后报：

```
启动失败：扩展启动后 15 秒内健康检查未通过（/music/api/ai/index）
```

## 根因

1. 壳是登录自启（`Run` 键 + `--autostart`），CWD = `C:\Windows\System32`；
2. `try_start` 用 `Command::new(exe)` 起服务，**没有设置工作目录** → 子进程继承 System32；
3. 引擎启动时在 CWD 建 `data/`（SQLite/收藏）→ `mkdir data: Access is denied` → panic 退出；
4. `wait_healthy` 见子进程提前退出立刻返回 false（设计如此），但错误文案仍写「15 秒内健康检查未通过」，
   把「进程秒退」误报成「起来但不健康」，排查被带偏。

实测复现：同一个 `engine.exe`，CWD 换成 `C:\Windows\System32` 必 panic；换成可写目录 1 秒 healthz 200。

## 修复

`Spec` 增加 `cwd: Option<PathBuf>`；`try_start` 先 `create_dir_all(cwd)` 再 `cmd.current_dir(cwd)`；
调用方（`svc.start` 与 autostart 两条路径）设为 `<data_root>/apps/<app_id>/data/svc/<service id>`。
cwd 不进 spec hash（壳派生值，用户无可确认语义）。附单测 `start_runs_child_in_spec_cwd`。

## 门禁

- `cargo fmt --check` / `cargo clippy --locked --all-targets` / `cargo test --locked --all-targets`
- `tools/check-exe.ps1 -ExpectedVersion 0.5.6`
- 真机验证：目标 cwd 起引擎 1 秒 `/music/api/ai/index` 200，`data/` 正常创建

## 影响面

所有声明了 `service` 的插件/应用（音匣 go-music-dl、网盘等）。服务若曾因 CWD 不可写而失败，升级后自动恢复。
cwd 变化对服务是「从不可写变可写」，不会破坏已有数据（旧数据在旧 CWD，通常不存在或无效）。

## 发布结果（v0.5.6）

```
tag v0.5.6 ��� GitHub Release(v0.5.6, 4 个资产) ��� webhook(release 事件) ��� 香港同步
   ��� /xshell.exe 302 /dl/xshell-0.5.6.exe（4,526,080 B，不可变）
   ��� /latest.json version=0.5.6 sha256=24eca700da6f…
```

| 项 | 值 |
|---|---|
| 首次尝试 | tag 推上去后单测假红（CI 的 8.3 短路径，见 lessons §6），Release 未创建 |
| 重试 | 修测试 + 重新打 tag（无 Release 资产，安全移动）→ CI `success` |
| 站点同步 | 首次 release 事件只来了 `created/edited/released`（无 `published`）→ webhook 未入队，香港 timer 兜底同步；已修 webhook 认 `released`（`webhook` 仓 `defeca9`），重投事件验证 `enqueue → done ok 49s` |
| 本机 | 已换成本次本地构建（ProductVersion 0.5.6），旧 exe 备份在 `target/release/xshell.exe.bak-*` |

