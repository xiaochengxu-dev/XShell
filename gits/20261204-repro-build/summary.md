# 2026-12-04 · 可复现构建（同一提交 → 同一份字节）

- logid: `20261204-repro-build`
- 时间: 2026-12-04（Asia/Shanghai）
- 背景: 0.5.7 因为 Actions 降级期间 tag 的两次事件各构建一遍，`build.rs` 把 `now()` 写进
  `built` / VERSIONINFO，同一 tag 出了两个哈希（`22408089…` / `c5e54a22…`）。当时用发布门禁
  「同一 tag 只允许一份字节」挡住了覆盖，但根治要靠可复现构建。

## 做了什么

1. `build.rs`：`XSHELL_BUILD_TIME` 与 VERSIONINFO 的构建时间改为 `build_time_iso8601()`——
   优先 `SOURCE_DATE_EPOCH`，未设置时退回 `now()`（本地 / 源码包构建行为不变）；
   增加 `cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH`。
2. `build.rs`：msvc 目标追加 `cargo:rustc-link-arg=/Brepro`，PE 头不再写链接时间戳。
3. `release.yml`：检出后把 `SOURCE_DATE_EPOCH` 设为该提交的 `%ct`（tag 提交时间）。
4. README 发布流程补一句口径。

## 验证（本地实测）

固定 `SOURCE_DATE_EPOCH=1764835200`，强制两次完整重建（touch 源码触发重编译 + 重链接）：

```
build1  hash 255e3233c18a8f5aab3762c82e4e521850b91d0f786eae848b81d9d41c97ef69
build2  hash 255e3233c18a8f5aab3762c82e4e521850b91d0f786eae848b81d9d41c97ef69   ← 一致
--version: built 2025-12-04T08:00:00Z（= epoch 时间，不是本机 now()）
```

门禁：fmt / clippy / test / check-exe 全绿；`gen_icon` 产物不变。

## 语义变化（要注意）

- `--version` / 关于页里的 **`built` 现在是「源码时间」**（tag 提交时间），不再是「CI 实际构建时刻」。
  这是可复现构建的标准做法；本地构建没设 `SOURCE_DATE_EPOCH` 时仍是真实时间。
- 跨机器/跨 runner 镜像仍然可能有差异（工具链版本相同才会字节一致）；发布门禁仍保留，
  用来挡住「真的换了一份产物」的情况。

## 遗留

- 香港 timer 仍按 tag 判重。发布门禁 + 可复现构建之后，「同 tag 换字节」已经没有合法来源，
  所以暂不改动服务器脚本（改它要手工 scp 到 190.92.241.251，且会牵动不可变文件策略）。
