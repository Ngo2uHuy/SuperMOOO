# Stop hook của Claude Code: có file nguồn đổi kể từ lần build trước thì build sang slot A/B
# (app đang chạy vẫn mở trong lúc build), build OK mới đóng bản cũ và mở bản mới.
# Build lỗi: giữ nguyên app cũ, trả lỗi (exit 2) để Claude sửa tiếp.
# Chạy tay: powershell -File .claude\hooks\rebuild-restart.ps1 -Force
param([switch]$Force)
$ErrorActionPreference = 'Stop'

$hookInput = $null
if (-not $Force) {
    try { $hookInput = [Console]::In.ReadToEnd() | ConvertFrom-Json } catch { }
}

$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$state = Join-Path $root '.artifacts\devrun'
New-Item -ItemType Directory -Force $state | Out-Null
$stamp = Join-Path $state 'last-build'

$last = if (Test-Path $stamp) { (Get-Item $stamp).LastWriteTimeUtc } else { [datetime]::MinValue }
$exts = '.cs', '.xaml', '.csproj', '.props', '.targets', '.resx', '.json', '.txt'
# Bỏ qua bin/obj vì chúng rất lớn (playwright, model runtime) và luôn mới hơn stamp.
$changed = Get-ChildItem (Join-Path $root 'src') -Directory | ForEach-Object {
    Get-ChildItem $_.FullName -File
    Get-ChildItem $_.FullName -Directory | Where-Object { $_.Name -notin 'bin', 'obj' } |
        ForEach-Object { Get-ChildItem $_.FullName -File -Recurse }
} | Where-Object { $exts -contains $_.Extension -and $_.LastWriteTimeUtc -gt $last } | Select-Object -First 1
if (-not $changed -and -not $Force) { exit 0 }

$running = @(Get-Process SuperMOOO.App -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -and $_.Path.StartsWith($root, [StringComparison]::OrdinalIgnoreCase) })

# Build vào slot không bị app đang chạy khoá.
$slot = if ($running | Where-Object { $_.Path -like '*\devrun-a\*' }) { 'devrun-b' } else { 'devrun-a' }
$artifacts = Join-Path $root ".artifacts\$slot"
$started = [datetime]::UtcNow
$out = & dotnet build (Join-Path $root 'src\SuperMOOO.App\SuperMOOO.App.csproj') -c Release --artifacts-path $artifacts -v q -nologo 2>&1 | Out-String
if ($LASTEXITCODE -ne 0) {
    $errors = ($out -split "`r?`n" | Where-Object { $_ -match ': error ' } | Select-Object -Unique -First 30) -join "`n"
    [Console]::Error.WriteLine("Build SuperMOOO.App lỗi, app cũ vẫn chạy:`n$errors")
    # Lần thứ hai liên tiếp vẫn lỗi thì không chặn nữa, tránh vòng lặp vô hạn.
    if ($hookInput -and $hookInput.stop_hook_active) { exit 0 }
    exit 2
}
if (-not (Test-Path $stamp)) { New-Item $stamp -ItemType File | Out-Null }
# Mốc = lúc bắt đầu build: file sửa trong lúc build vẫn được build ở lần sau.
(Get-Item $stamp).LastWriteTimeUtc = $started

# Release: bản Debug không tối ưu JIT nên UI (chuyển màn, lưới dữ liệu) chậm thấy rõ khi dùng hằng ngày.
$exe = Join-Path $artifacts 'bin\SuperMOOO.App\release\SuperMOOO.App.exe'
# Kill tương đương thoát cứng của app: tiến trình con nằm trong Job Object nên chết theo,
# job dở được hàng đợi chạy lại ở lần mở sau.
foreach ($p in $running) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
foreach ($p in $running) { try { $p.WaitForExit(15000) | Out-Null } catch { } }
Start-Process $exe -WorkingDirectory (Split-Path $exe)
Write-Output "Đã build và mở lại SuperMOOO.App ($slot)."
exit 0
