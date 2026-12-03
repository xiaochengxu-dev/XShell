# Lessons

## 1. 「健康检查未通过」不等于「服务起来了但不健康」

`wait_healthy` 把「子进程已退出」和「等到超时」都归成 false，错误文案只覆盖后者。
一个进程秒退的故障，被报成「15 秒内没通过」，排查方向直接跑偏（先怀疑插件/引擎，实际是环境）。

**下次**：三态返回 + 捕获子进程 stderr（`<cwd>/stderr.log`）+ 错误里带退出码。诊断信息比文案重要。

## 2. 启动时刻的 CWD 是「谁启动我」决定的，不是「我在哪」

Explorer（含 `Run` 键）给子进程的 CWD 是 `C:\Windows\System32`；从终端/快捷方式启动又是另一个值。
任何会写相对路径的程序，只要生命周期归别人管，就不能假设 CWD。

**规则**：壳启动的任何服务，cwd 必须由壳显式指定为可写目录（本仓已修，见 `docs/xshell-v0.5-本机服务直连.md` §5）。

## 3. 审计日志要看「时间形状」

4 次失败间隔 2.3 秒，与常量 `HEALTH_TIMEOUT=15s` 对不上——时间形状本身就是证据。
以后先对齐「日志时间 vs 代码里的常量」，再读文案。

## 4. 换 exe 前先确认自己被哪份构建服务

本次排查绕了一圈：`D:\xiaochengxu-dev\xshell\target\release` 与 `D:\work\xiaozhai-dev\target\release` 是两份 checkout，
真正运行的是后者（`Get-Process xshell → Path` 一眼可见）。**先看进程的 Path，再读源码。**

## 5. 打包/安装失败先找「谁占着目录」

`plugin install` 报「保留旧版本失败：拒绝访问」并不是权限策略问题，而是我之前用共享包目录当过 CWD
起了个测试引擎进程，目录被占 → 改名失败。杀掉进程 + 清掉残留 `.prev` 后安装成功。

**规则**：调试服务时别把 cwd 指到会被打包/替换的目录；调试完随手 kill。

## 6. 路径断言在 CI 会假红：8.3 短名 vs 长名

单测里 `std::env::temp_dir()` 在本机返回长名，在 GitHub runner 上返回 `C:\Users\RUNNER~1\AppData\Local\Temp`；
子进程（PowerShell `Get-Location`）报的是长名。直接 `assert_eq!` 字符串 → v0.5.6 首次发布流水线单测假红，
构建/发布步骤全被跳过。修法：两边都 `fs::canonicalize` 再比。

**规则**：单测里比较任何由「系统给的路径」派生出来的字符串（temp_dir、cwd、exe 路径），先 canonicalize。

