param([int]$Port = 8787)
$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
Write-Host "Serving $dir" -ForegroundColor Cyan
Write-Host "  应用入口: http://127.0.0.1:$Port/" -ForegroundColor Green
Write-Host "  跨源反例: http://localhost:$Port/evil.html" -ForegroundColor Yellow
Write-Host "（Ctrl+C 退出）"
python -m http.server $Port --bind 127.0.0.1 --directory $dir
