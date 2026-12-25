# Sinh aivs_worker_pb2*.py từ proto\aivs_worker.proto; cần grpcio-tools trong Python được dùng.
param([string]$Python = "python")
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root "ai_worker\aivs_worker\gen"
& $Python -m grpc_tools.protoc "-I$root\proto" "--python_out=$out" "--grpc_python_out=$out" "$root\proto\aivs_worker.proto"
if ($LASTEXITCODE -ne 0) { throw "protoc lỗi ($LASTEXITCODE)" }
# protoc sinh import tuyệt đối; trong package phải là import tương đối.
$grpcFile = Join-Path $out "aivs_worker_pb2_grpc.py"
# Đọc/ghi qua .NET: Get-Content/Set-Content của PS 5.1 đọc ANSI (hỏng tiếng Việt trong docstring) và ghi kèm BOM.
$utf8 = New-Object System.Text.UTF8Encoding $false
$text = [IO.File]::ReadAllText($grpcFile, $utf8) -replace '(?m)^import aivs_worker_pb2 as', 'from . import aivs_worker_pb2 as'
[IO.File]::WriteAllText($grpcFile, $text, $utf8)
New-Item -ItemType File -Force (Join-Path $out "__init__.py") | Out-Null
