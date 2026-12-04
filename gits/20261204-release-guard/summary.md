# 2026-12-04 · 发布门禁：一个 tag 只允许一份字节

- logid: `20261204-release-guard`
- 时间: 2026-12-04（Asia/Shanghai）
- 触发: 发布 0.5.7 时 GitHub Actions 降级（`degraded_performance`），我在降级期间
  **删了 tag 又重推**；恢复后两次 push 事件都跑了，同一 tag 构建出两个 exe。

## 事故经过

```
01:15:37  run #1（7m11s）→ 构建 A（built 01:20:38Z）→ 01:22:17Z 发布 Release → webhook → 香港同步 A
01:16:33  run #2（13m8s）→ 构建 B（built 01:27:46Z）→ 01:29 覆盖同一 Release 的资产
```

- A、B 都是 `0.5.7 / commit 82623ae (clean)`，只有 build.rs 嵌进的 `built` 时间不同 → 哈希不同；
- 站点（`latest.json` + `/dl/xshell-0.5.7.exe`）是 A（`22408089…`），GitHub 资产被覆盖成 B（`c5e54a22…`）；
- 香港 timer 按「tag + 文件存在」判重（`xshell-sync-release.py`），不会再拉 → 两边永久分叉；
- 两边各自自洽（站点 sha = 站点文件；GitHub SHA256SUMS = GitHub 资产），但跨面核对对不上。

## 处置

1. **收敛**：以站点已部署的 A 为准（不动一年 immutable 的 `/dl/xshell-0.5.7.exe`、不动已发出去的
   `latest.json`），把 A 重新上传到 GitHub Release，并重算 `SHA256SUMS.txt`。
   验证：GitHub `SHA256SUMS` = GitHub 资产 sha = 站点 `latest.json.sha256` = `224080892aef…`。
2. **门禁**：`release.yml` 新增「防重复发布（同一 tag 只允许同一份字节）」步骤：
   已存在且 sha 相同 → 跳过上传（幂等重跑）；sha 不同 → **失败**，要求发新 tag。
3. 流程：Actions 降级时**不要删 tag 重推**；事件积压会在恢复后重复触发。

## 还差的（未做）

- ~~**可复现构建**~~：2026-12-04 已做（`gits/20261204-repro-build/`）——`build.rs` 的 `built` 取
  `SOURCE_DATE_EPOCH`（未设时退回 now()），msvc 追加 `/Brepro`，CI 把该变量设成 tag 提交时间；
  本地两次强制重建哈希一致（`255e3233…`）。发布门禁继续兜底「真的换了产物」。
- 香港 timer 的判重仍按 tag；有了发布门禁 + 可复现构建，「同 tag 换字节」已没有合法来源，暂不改。

## 教训

- 「删 tag 重推」在有事件积压的系统里等于**制造第二个构建**，不是重试。
- 判断发布是否幂等，看的是**字节**，不是版本号。
