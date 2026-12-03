# 详情：一条链路追到 CWD

## 1. 表面症状与第一个错误假设

音匣「音源」页点「启动」→ 15 秒后 `EIO`。第一反应是插件或引擎坏了，但：

- 同一个 `engine.exe`（共享包里的 `svc/engine.exe`，sha256 `55AA8C87…`）手动跑 `web -p 18081 …` 1 秒就 200；
- 审计日志里 4 次 `svc.start` 都是「pending → 约 2.3s 后 EIO」，不符合 15 秒轮询耗尽的形状。

2.3 秒这个数字是关键：`wait_healthy` 每次循环先 `child.try_wait()`，**子进程一退就立刻返回 false**。
所以「15 秒」只是文案，真实情况是**进程启动后立刻退出**。

## 2. 让子进程自己说话

壳启动子进程时 `stdout/stderr` 都是 `Stdio::null()`，看不到错误。用同样参数手动起一次并重定向：

```
C:\Users\boyce\XShellData\plugins\gomusicdl\svc\engine.exe web -p 18282 --base-path /music --no-browser
  (WorkingDirectory = C:\Windows\System32)
```

stderr：

```
Failed to read web auth settings: mkdir data: Access is denied.
panic: Failed to create SQLite directory: mkdir data: Access is denied.
```

## 3. 差异只剩 CWD

对照组：

| 条件 | 结果 |
|---|---|
| cwd = 包目录（可写） | 1 秒 200 |
| cwd = `C:\Windows\System32` | 立刻 panic 退出 |
| cwd = `<data_root>/apps/<app_id>/data/svc/gomusicdl-engine` | 1 秒 200，生成 `data/` |

壳的 `try_start` 只传了 args，没传 cwd → 继承 xshell 的 CWD。而壳是 `Run` 键自启，
Explorer 给这类进程的 CWD 是 `C:\Windows\System32`。

## 4. 修复

```rust
// service.rs
pub struct Spec { …, pub cwd: Option<PathBuf> }

fn try_start(&self, app: &str, spec: &Spec) -> Result<u16, String> {
    let port = pick_port()?;
    let mut cmd = Command::new(&spec.exe);
    if let Some(dir) = spec.cwd.as_deref() {
        std::fs::create_dir_all(dir).map_err(…)?;
        cmd.current_dir(dir);
    }
    …
}
```

调用方（`src/main.rs` 两处：`svc.start` 与 autostart）设 `spec.cwd = Some(appdata.join("svc").join(&decl.id))`。

## 5. 验证

1. 单测 `start_runs_child_in_spec_cwd`：用 PowerShell stub 记录自己的 CWD，断言落在 spec.cwd；
2. 真机：在上述目录起引擎 → 1 秒 200；`data/` 落在该目录；
3. 换壳后重启，二进制里能查到新错误文案（`创建服务数据目录失败`），确认换的是新构建。

## 6. 发布

`Cargo.toml 0.5.6` → commit → tag `v0.5.6` → GitHub Release → webhook → 香港同步。
