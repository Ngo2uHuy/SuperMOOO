param(
    [string]$Output = (Join-Path $PSScriptRoot '..\.artifacts\rust-portable'),
    [string]$TargetDir = (Join-Path $PSScriptRoot '..\.artifacts\rust-release'),
    [string]$VlcRuntime = '',
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$outputPath = [IO.Path]::GetFullPath($Output)
$targetPath = [IO.Path]::GetFullPath($TargetDir)
if (Test-Path -LiteralPath $outputPath) { throw "Đích đóng gói đã tồn tại: $outputPath" }

function Get-PeMachine([string]$Path) {
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
    try {
        if ($reader.ReadUInt16() -ne 0x5A4D) { throw "File không phải PE Windows: $Path" }
        $reader.BaseStream.Position = 0x3C
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x00004550) { throw "PE header không hợp lệ: $Path" }
        $reader.ReadUInt16()
    } finally {
        $reader.Dispose()
    }
}

if (-not $SkipBuild) {
    cargo build --workspace --release --locked --offline --manifest-path (Join-Path $root 'rust\Cargo.toml') --target-dir $targetPath
    if ($LASTEXITCODE -ne 0) { throw 'Build Release Rust thất bại.' }
}
$exe = Join-Path $targetPath 'release\supermooo-app.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "Thiếu bản Release: $exe" }
$machine = Get-PeMachine $exe
# Bộ FFmpeg và model server đang có trong repo được đóng gói cho Windows x64.
if ($machine -ne 0x8664) { throw 'Bộ công cụ đi kèm yêu cầu executable Rust Windows x64.' }
$vlcArch = 'win-x64'

if (-not $VlcRuntime) {
    $candidates = @(
        (Join-Path $root "tools\libvlc\$vlcArch"),
        (Join-Path $root 'tools\libvlc')
    )
    $appBin = Join-Path $root 'src\SuperMOOO.App\bin'
    foreach ($config in 'Debug', 'Release') {
        foreach ($item in (Get-ChildItem -LiteralPath (Join-Path $appBin $config) -Directory -ErrorAction SilentlyContinue | Sort-Object Name -Descending)) {
            $candidates += Join-Path $item.FullName "libvlc\$vlcArch"
            $candidates += Join-Path $item.FullName "$vlcArch\libvlc\$vlcArch"
        }
    }
    $VlcRuntime = $candidates | Where-Object { Test-Path -LiteralPath (Join-Path $_ 'libvlc.dll') -PathType Leaf } | Select-Object -First 1
}
if (-not $VlcRuntime) { throw 'Thiếu bộ LibVLC hiện có. Chỉ định thư mục qua -VlcRuntime.' }
$vlc = (Resolve-Path -LiteralPath $VlcRuntime).Path
foreach ($name in 'libvlc.dll', 'libvlccore.dll', 'plugins') {
    if (-not (Test-Path -LiteralPath (Join-Path $vlc $name))) { throw "Thiếu $name trong runtime LibVLC." }
}
foreach ($name in 'libvlc.dll', 'libvlccore.dll') {
    if ((Get-PeMachine (Join-Path $vlc $name)) -ne $machine) { throw "Sai kiến trúc của $name." }
}

$tools = Join-Path $root 'tools'
foreach ($name in 'ffmpeg.exe', 'ffprobe.exe', 'yt-dlp.exe', 'native_tts\audiocpp_server.exe',
        'audiocpp_v0.9.8_cpu\audiocpp_server.exe', 'audiocpp_v0.9.8_vulkan\audiocpp_server.exe',
        'llama_cpp\llama-server.exe', 'vina_tts\vina-tts.exe', 'vina_tts\LICENSE', 'vina_tts\NOTICE', 'hyperframes') {
    if (-not (Test-Path -LiteralPath (Join-Path $tools $name))) { throw "Thiếu tools\$name." }
}
$worker = Join-Path $root 'ai_worker'
if (-not (Test-Path -LiteralPath (Join-Path $worker 'requirements.lock') -PathType Leaf)) { throw 'Thiếu requirements.lock của AI worker.' }

function Copy-Runtime([string]$Source, [string]$Destination, [string[]]$Options = @()) {
    robocopy $Source $Destination /E /XJ /R:1 /W:1 @Options | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "Không chép được runtime từ $Source (robocopy $LASTEXITCODE)." }
}

$parent = Split-Path -Parent $outputPath
foreach ($source in $tools, $worker, $vlc) {
    $prefix = $source.TrimEnd('\','/') + [IO.Path]::DirectorySeparatorChar
    if ($outputPath.StartsWith($prefix,[StringComparison]::OrdinalIgnoreCase)) {
        throw "Chọn đích đóng gói nằm ngoài thư mục đầu vào: $source"
    }
}
$stage = Join-Path $parent ('supermooo-rust-stage-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path (Join-Path $stage 'tools') | Out-Null
try {
    Copy-Item -LiteralPath $exe -Destination $stage
    foreach ($name in 'ffmpeg.exe', 'ffprobe.exe', 'yt-dlp.exe') {
        Copy-Item -LiteralPath (Join-Path $tools $name) -Destination (Join-Path $stage 'tools')
    }
    foreach ($name in 'native_tts', 'audiocpp_v0.9.8_cpu', 'audiocpp_v0.9.8_vulkan', 'llama_cpp', 'vina_tts') {
        Copy-Runtime (Join-Path $tools $name) (Join-Path $stage "tools\$name") @('/XF', '*.gguf', '*.zip', 'audiocpp_cli.exe', 'audiocpp_gguf.exe', 'sea_g2p.h')
    }
    Copy-Runtime (Join-Path $tools 'hyperframes') (Join-Path $stage 'tools\hyperframes')
    Copy-Runtime $vlc (Join-Path $stage "libvlc\$vlcArch") @('/XF', '*.lib', '*.pdb')
    Copy-Runtime $worker (Join-Path $stage 'ai_worker') @('/XD', '.venv', '__pycache__', 'models', 'tests')
    [IO.Directory]::Move($stage, $outputPath)
    Write-Output (Join-Path $outputPath 'supermooo-app.exe')
} catch {
    throw "Đóng gói thất bại. Thư mục tạm: $stage. $($_.Exception.Message)"
}
