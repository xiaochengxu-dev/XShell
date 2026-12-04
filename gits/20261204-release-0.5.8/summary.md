# 发布 0.5.8：图标统一到「匣」家族（summary）

- logid: `20261204-release-0.5.8`
- 时间: 2026-12-04（Asia/Shanghai）
- 基线: `8f798c4`（`rgba_maskable` 标 allow）+ `6624ed6 release: 0.5.8`（tag `v0.5.8`）
- 目标: 壳 / 托盘 / exe / 面板页头 / 关于页 / 产品页 / 测试台图标统一成一份源
  （`src/icon.rs`，橙底 `#FF7A45` + 深墨 `>_`），并让发布门禁挡住「同一 tag 两个字节」。

## 链路结果

```
tag v0.5.8 → GitHub Release(v0.5.8) → webhook(release 事件) → 香港同步
  → /xshell.exe 302 /dl/xshell-0.5.8.exe（4,503,040 B，不可变）
  → /latest.json version=0.5.8 sha256=f774cdc4…（已线上核对）
```

| 项 | 值 |
|---|---|
| Release | `v0.5.8`，非 draft / 非 prerelease，4 个资产（exe 4,503,040 B） |
| 站点 | `latest.json` 已是 0.5.8（`releasedAt 08:03:11Z`）；`/xshell.exe` → `/dl/xshell-0.5.8.exe` |
| 哈希 | GitHub `SHA256SUMS.txt` 与站点 `latest.json.sha256` 同为 `f774cdc43c78…c941fe` |
| Release 流水线 | `47293256778` success；**「防重复发布」门禁首次上线即通过**（Release 不存在 → 正常发布） |

## 本次包含

1. 图标单源：`src/icon.rs` 一套几何 / 配色产出 `.ico` + `xshell-{192,256,512}.png` +
   `maskable-512` + `xshell.svg`；面板页头与关于页都由 `panel_html()` 注入 `svg_markup()`，
   关于页原来手抄的蓝色渐变 SVG 已删除。
2. 跨仓拷贝：`xshell-web`（256/512）、`xshell-test`（五件 + manifest `?v=` 1→2）、
   `www`（三站共用小程标族）、`plugins`（共用小程标）。
3. 发布门禁：同一 tag 已发布且字节相同 → 跳过上传；字节不同 → 失败，要求发新 tag。

## 验证

- 本地：fmt / clippy / test（199 + 6）/ check-exe（ProductVersion 0.5.8）全绿；
  `gen_icon` 重跑产物字节不变。
- 线上：Release 资产 sha = 站点 `latest.json` sha；三站图标已核到同一字节
  （xshell-test `icon-512=5BFAF632680B`、`icon-192=DADB5B4568CB`，www/plugins `icon=1D00FC193E12`）。
- **回下载复核**：从站点拉 `/dl/xshell-0.5.8.exe`（4,503,040B，sha `f774cdc4…` 与 `SHA256SUMS` /
  `latest.json` 三处一致）；用 `[System.Drawing.Icon]::ExtractAssociatedIcon()` 取它的 32×32 图标，
  底色像素 `(255,122,69)` = `#FF7A45`、图形是深墨 `>_` —— 用户装到的那份安装包确实带新图标，
  不只是仓库里的 `.ico` 换了。

## 注意

- **不要删 tag 重推**：0.5.7 就是这么产生两个字节的；现在门禁会拒绝，但仍别制造无意义的重跑。
- 图标改动只改 `src/icon.rs`，然后 `cargo run --example gen_icon` 再按清单拷贝；不要在站点仓手改 SVG。
- 可复现构建（msvc `/Brepro` + `SOURCE_DATE_EPOCH`）仍未做，登记在
  `gits/20261204-release-guard/`。
