# 经验与坑

## 工程/工具

- **PowerShell 写 JSON 会带 BOM**：`Set-Content -Encoding utf8` 在 PS5.1/pwsh 下可能加 BOM，
  Rust `serde_json` 解析失败（`expected value at line 1 column 1`）。用
  `[System.IO.File]::WriteAllText($p, $t, (New-Object System.Text.UTF8Encoding($false)))`。
- **`git commit -F` 的 message 文件同样会带 BOM**：提交标题开头会出现 ``。
  用 `-F` 写中文时先确认文件无 BOM（否则历史里一直带着个 `\ufeff`）。
- **`node --check web/js/*.js` 不展开通配符**（报 MODULE_NOT_FOUND），必须
  `Get-ChildItem web/js -Recurse -Filter *.js | ForEach-Object { node --check $_.FullName }`。
- **改完 Rust 记得 `cargo build`**：`cargo test` 只更新测试 harness，`target\debug\xshell.exe`
  还是旧的，CLI 会报“未知子命令”（踩过两次）。
- **正在运行的 exe 不能被覆盖**：`cargo build --release` 会失败（`failed to remove file`）；
  先退出壳（或改名）再构建。升级逻辑本身正是利用“运行中可改名”绕开这一点。
- **`zip` crate 的 `f.name()` 返回 `Result<Cow<str>>`**，要 `.map_err(...)?`；同一 `by_index`
  句柄上再借 `ZipWriter` 会双重可变借用。

## 设计/行为

- **L2 会遮蔽共享插件**：应用扫描顺序 L1 → 私有 → 共享，同 id 先到先得。迁移到 shared 后
  必须删掉旧 L2 副本，否则列表里还是旧的那份（这次就是把 `apps/1273…/data/plugins/gomusicdl`
  备份走才生效）。
- **CLI 只装本地文件**：URL 安装是应用内 `pkg.install`，别在指南里写成 `plugin install <url>`。
- **`--dev` 不等于“随便装”**：未签名包可以 `--dev`，但 `shared` 一律拒绝——否则共享目录就成了后门。
- **回滚分支最容易写反**：`recover()` 在“当前 exe 是 `.old`”时早退，等于回滚永不执行；
  这个 bug 是**真机测试**（而不是单测）抓到的，所以“发版后自己升一次”要写进流程。
- **`recover()` 必须早于 CLI**：`--version` 这种“看一眼”的调用也要先自愈，否则 `.old` 场景永远走不到。
- **catalog 私钥丢失的代价**：需要重新发布公钥并让所有用户重新 `trust import`；
  私钥要离线备份（age 加密、两处异地），且永不入仓。
- **公开仓不写本机路径**：`plugins/AGENTS.md` 里的私钥路径改成 `$K = "<本机私钥目录>"` 占位符。
- **unofficial 插件不上 catalog**：catalog 是公开分发渠道；自用插件走本机 `plugin install`（shared 签名即可）。
