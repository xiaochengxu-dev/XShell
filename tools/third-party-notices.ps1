<#
.SYNOPSIS
  生成 THIRD-PARTY-NOTICES.txt：随二进制分发的第三方组件与许可原文。

.DESCRIPTION
  MIT / Apache-2.0 这类许可要求分发二进制时随附「版权声明 + 许可原文」。本脚本：

    1. 从 `cargo metadata --locked` 取依赖图，只保留 **Windows 构建真正会链接** 的包
       （其余平台的依赖 cargo 也会列出来，但不会进 exe，没必要写进清单）；
    2. 在本地 cargo registry 源码目录里找每个 crate 自带的 LICENSE* / COPYING* / NOTICE*；
    3. 包内没带许可文件的，从 `tools/notices-fallback/<上游项目>/` 兜底取（见该目录的 crates.txt）；
    4. 原文按内容去重归并输出：组件索引 → 许可原文 → 仍缺原文的组件。

  只读本地 registry 缓存，不联网；构建过一次后再跑即可（CI 里放在 build 之后）。
  输出 LF + 无 BOM，方便进 git diff / 被其他工具消费。

.PARAMETER OutFile
  输出路径；相对路径按仓库根解析。默认在仓库根生成 THIRD-PARTY-NOTICES.txt。

.PARAMETER Strict
  有任何组件拿不到许可原文时以非零码退出。发布链路用它当硬门禁。

.EXAMPLE
  ./tools/third-party-notices.ps1 -OutFile target/release/THIRD-PARTY-NOTICES.txt -Strict
#>
[CmdletBinding()]
param(
    [string]$OutFile = 'THIRD-PARTY-NOTICES.txt',
    [switch]$Strict
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    # cargo 会把「Downloading crates ...」这类进度打到 stderr；PowerShell 5.1 在
    # $ErrorActionPreference='Stop' 下会把它当终止错误，所以只取 stdout、退出码单独判。
    $lines = & cargo metadata --locked --format-version 1 2>$null
    if ($LASTEXITCODE -ne 0) { throw "cargo metadata 失败（退出码 $LASTEXITCODE）" }
    $meta = ($lines -join "`n") | ConvertFrom-Json

    $rootName = 'xshell'

    # ---- 1. 只保留 Windows 可达的依赖 ----
    $byId = @{}
    foreach ($node in $meta.resolve.nodes) { $byId[$node.id] = $node }
    $reachable = @{}
    $queue = New-Object System.Collections.Queue
    $reachable[$meta.resolve.root] = $true
    $queue.Enqueue($meta.resolve.root)
    while ($queue.Count -gt 0) {
        $node = $byId[$queue.Dequeue()]
        foreach ($dep in $node.deps) {
            $onWindows = $false
            foreach ($kind in $dep.dep_kinds) {
                if (-not $kind.target -or $kind.target -match 'windows') { $onWindows = $true; break }
            }
            if ($onWindows -and -not $reachable.ContainsKey($dep.pkg)) {
                $reachable[$dep.pkg] = $true
                $queue.Enqueue($dep.pkg)
            }
        }
    }

    $packages = @($meta.packages | Where-Object {
            $_.source -ne $null -and $_.name -ne $rootName -and $reachable.ContainsKey($_.id)
        } | Sort-Object name, version)

    if ($packages.Count -eq 0) { throw '没有解析到任何第三方依赖' }

    # ---- 2. 兜底许可目录：<项目>/LICENSE* + <项目>/crates.txt ----
    $fallbackRoot = Join-Path $PSScriptRoot 'notices-fallback'
    $fallbackFor = @{}
    if (Test-Path -LiteralPath $fallbackRoot) {
        foreach ($proj in @(Get-ChildItem -LiteralPath $fallbackRoot -Directory)) {
            $listFile = Join-Path $proj.FullName 'crates.txt'
            if (-not (Test-Path -LiteralPath $listFile)) { continue }
            foreach ($name in [System.IO.File]::ReadAllLines($listFile)) {
                $trimmed = $name.Trim()
                if ($trimmed) { $fallbackFor[$trimmed] = $proj.FullName }
            }
        }
    }

    # 许可文件名：LICENSE / LICENCE / COPYING / NOTICE / UNLICENSE / COPYRIGHT 开头都算。
    $licenseFilePattern = '^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE|COPYRIGHT)'

    function Get-LicenseFiles([string]$dir) {
        if (-not $dir -or -not (Test-Path -LiteralPath $dir)) { return @() }
        return @(Get-ChildItem -LiteralPath $dir -File |
                Where-Object { $_.Name -match $licenseFilePattern } |
                Sort-Object Name)
    }

    # ---- 3. 逐个组件收集 ----
    $index = New-Object System.Collections.Generic.List[string]
    $applicable = @{}
    $textOrder = New-Object System.Collections.Generic.List[string]
    $missing = New-Object System.Collections.Generic.List[string]

    foreach ($pkg in $packages) {
        $label = "$($pkg.name) $($pkg.version)"
        $license = if ($pkg.license) { $pkg.license } else { '（未声明）' }
        $repo = if ($pkg.repository) { $pkg.repository } else { 'crates.io' }

        $files = @(Get-LicenseFiles ([System.IO.Path]::GetDirectoryName($pkg.manifest_path)))
        $fromFallback = $false
        if ($files.Count -eq 0 -and $fallbackFor.ContainsKey($pkg.name)) {
            $files = @(Get-LicenseFiles $fallbackFor[$pkg.name])
            $fromFallback = $files.Count -gt 0
        }

        $suffix = if ($fromFallback) { ' —（原文取自上游仓库，该 crate 未随包附带）' } else { '' }
        $index.Add(('- {0} — {1} — {2}{3}' -f $label, $license, $repo, $suffix))

        if ($files.Count -eq 0) {
            $missing.Add(('- {0} — {1} — {2}' -f $label, $license, $repo))
            continue
        }

        $chunks = New-Object System.Collections.Generic.List[string]
        foreach ($f in $files) {
            # ReadAllText 走 .NET 默认（UTF-8 + BOM 探测），比 Get-Content 的代码页行为稳定。
            $text = [System.IO.File]::ReadAllText($f.FullName)
            $text = $text -replace "`r`n", "`n"
            $text = $text.TrimEnd()
            if (-not $text) { continue }
            if ($files.Count -gt 1) { $chunks.Add("----- $($f.Name) -----`n$text") }
            else { $chunks.Add($text) }
        }
        if ($chunks.Count -eq 0) {
            $missing.Add(('- {0} — {1} — {2}' -f $label, $license, $repo))
            continue
        }

        $merged = $chunks -join "`n`n"
        if (-not $applicable.ContainsKey($merged)) {
            $applicable[$merged] = New-Object System.Collections.Generic.List[string]
            $textOrder.Add($merged)
        }
        $applicable[$merged].Add($label)
    }

    # ---- 4. 拼输出 ----
    $out = New-Object System.Text.StringBuilder
    [void]$out.AppendLine('XShell 第三方组件许可清单（THIRD-PARTY-NOTICES）')
    [void]$out.AppendLine('================================================')
    [void]$out.AppendLine('')
    [void]$out.AppendLine('本文件由 tools/third-party-notices.ps1 在发布时自动生成，请勿手工编辑。')
    [void]$out.AppendLine('覆盖范围：cargo metadata --locked 中，Windows 构建实际会链接的全部依赖（含传递依赖与构建依赖）。')
    [void]$out.AppendLine('许可原文已按内容去重归并：每段原文前是该原文适用的组件列表。')
    [void]$out.AppendLine('')
    [void]$out.AppendLine('一、组件索引（' + $packages.Count + ' 个）')
    [void]$out.AppendLine('')
    foreach ($line in $index) { [void]$out.AppendLine($line) }
    [void]$out.AppendLine('')
    [void]$out.AppendLine('二、许可原文（' + $textOrder.Count + ' 段）')
    [void]$out.AppendLine('')

    $n = 0
    foreach ($text in $textOrder) {
        $n++
        $names = $applicable[$text]
        [void]$out.AppendLine("==== 原文 $n / $($textOrder.Count)（适用 $($names.Count) 个组件） ====")
        foreach ($name in $names) { [void]$out.AppendLine("  * $name") }
        [void]$out.AppendLine('')
        [void]$out.AppendLine($text)
        [void]$out.AppendLine('')
    }

    if ($missing.Count -gt 0) {
        [void]$out.AppendLine('三、未随包提供许可原文的组件（需人工补充）')
        [void]$out.AppendLine('')
        [void]$out.AppendLine('下列组件在本机 registry 缓存与 tools/notices-fallback/ 里都没有找到许可原文；')
        [void]$out.AppendLine('发布前请把它们上游仓库的 LICENSE 放进 tools/notices-fallback/<项目>/ 并在 crates.txt 里登记。')
        [void]$out.AppendLine('')
        foreach ($line in $missing) { [void]$out.AppendLine($line) }
        [void]$out.AppendLine('')
    }

    $target = if ([System.IO.Path]::IsPathRooted($OutFile)) { $OutFile } else { Join-Path $repoRoot $OutFile }
    $targetDir = [System.IO.Path]::GetDirectoryName($target)
    if ($targetDir -and -not (Test-Path -LiteralPath $targetDir)) {
        New-Item -ItemType Directory -Force -Path $targetDir | Out-Null
    }
    [System.IO.File]::WriteAllText($target, $out.ToString(), (New-Object System.Text.UTF8Encoding($false)))

    $sizeKb = [math]::Round((Get-Item -LiteralPath $target).Length / 1KB, 1)
    Write-Host ("第三方组件 {0} 个；许可原文 {1} 段；缺原文 {2} 个；输出 {3}（{4} KB）" -f
        $packages.Count, $textOrder.Count, $missing.Count, $target, $sizeKb)

    if ($Strict -and $missing.Count -gt 0) {
        throw "有 $($missing.Count) 个组件缺少许可原文（见 $target 第三节）"
    }
}
finally {
    Pop-Location
}
