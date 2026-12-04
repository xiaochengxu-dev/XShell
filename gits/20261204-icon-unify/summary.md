# 2026-12-04 · 图标统一到「匣」家族（单一源）

- logid: `20261204-icon-unify`
- 时间: 2026-12-04（Asia/Shanghai）
- 目标: 壳图标是蓝底白色 `>_`，和墨匣 / 音匣 / 云匣 / XUI 的橙底深墨不是一套；
  且「关于」页还手抄了一份蓝色渐变 SVG —— 同一品牌三个出口各画各的。

## 做法

- **唯一源**：`src/icon.rs`（32 网格 / 圆角 7 / 底 `#FF7A45` / 墨 `#14161A` / 笔画 3.2 / 满画布）。
  几何 + 配色 + 单测都在这里，`rgba()` / `rgba_maskable()` / `svg_markup()` 三个出口共用常量。
- **产物**：`cargo run --example gen_icon` 一次性产出
  `assets/xshell.ico`（9 尺寸）+ `xshell-{192,256,512}.png` + `xshell-maskable-512.png` + `xshell.svg`。
- **面板**：页头 `<!--brand-logo-->`、关于页 `<!--about-logo-->` 两个占位都由
  `panel_html()` 换成 `icon::svg_markup()`；关于页原来那份蓝色渐变是手抄的第二份，已删。
  单测断言两个占位都不残留。
- **跨仓拷贝（同一次提交）**：
  - `xshell-web/assets/xshell-{256,512}.png`（产品页 / og:image）
  - `xshell-test/site/icon-{192,256,512}.png` + `icon-maskable-512.png` + `icon.svg`，
    manifest 的 `?v=` 1→2（否则已装应用不换图标）
  - `www/assets/icons/{www-192,www-512,www-maskable-512,apple-touch-icon}.png`、`favicon.ico`
  - `plugins/assets/icon.png`（与 `www/assets/icons/www-192.png`、`xshell-web/assets/icon.png` 同一字节）

## 验证

- 字节一致性（sha256 前 12 位）：xshell ↔ xshell-test 的 192 / maskable / SVG 相同；
  xshell ↔ xshell-web 的 256 / 512 相同；三站共用的小程标 `1D00FC193E12…` 一致。
- `cargo run --example gen_icon` 重跑后 `git status` 无新增差异（产物可重建）。
- 门禁：fmt / clippy / test（199 + 6）/ check-exe（ProductVersion 0.5.7）；
  xshell-test `python tools/check.py` 9/9。

## 注意

- 改图标只改 `src/icon.rs`，然后重跑 gen_icon，再按上面清单拷贝；**不要在站点仓手改 SVG**
  （测试台曾手抄一份 `icon.svg` 与壳的几何漂移过）。
- `assets/xshell.ico` 是 exe 资源的一部分，`tools/check-exe.ps1` 会验资源目录非空；
  只改 PNG 不改 .ico 会让托盘 / 资源管理器还是旧图。
