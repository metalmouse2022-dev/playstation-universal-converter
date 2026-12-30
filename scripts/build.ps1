<#
.SYNOPSIS
    构建「PlayStation 万能转换姬 2.0」EXE：
      - 默认模式：外置 ./bin/ 工具目录，适合开源源码直接构建
      - -EmbedTools：将用户自备的 src-tauri\.bundle_staging\tools.pspak.zst 打包为单文件绿色便携版
#>
param(
    [switch]$EmbedTools
)

$ErrorActionPreference = "Stop"
$Root = Resolve-Path (Join-Path $PSScriptRoot "..")
$OutDir = Join-Path $Root "release"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

Set-Location -LiteralPath $Root
$env:CARGO_REGISTRIES_CRATES_IO_PROTOCOL = "sparse"
$env:CARGO_HTTP_MULTIPLEXING = "false"

Write-Host "`n=== 1. 构建前端资源 (npm run build) ===" -ForegroundColor Cyan
npm run build

$TauriExe = Join-Path $Root "src-tauri\target\release\ps-convert-glass.exe"
$DstExe = Join-Path $OutDir "PlayStation万能转换姬2.0.exe"

if ($EmbedTools) {
    $StagingPak = Join-Path $Root "src-tauri\.bundle_staging\tools.pspak.zst"
    if (-not (Test-Path -LiteralPath $StagingPak)) {
        throw "缺少 $StagingPak。请先将自备的外部 CLI 工具打包至该路径（PSPK Zstd 帧）。"
    }
    Write-Host "`n=== 2. 构建单文件便携版（内嵌外部 CLI 工具包） ===" -ForegroundColor Cyan
    npx tauri build --no-bundle -- --features "embed-tools"
} else {
    Write-Host "`n=== 2. 构建开源标准版（外置 ./bin/ 工具目录） ===" -ForegroundColor Cyan
    npx tauri build --no-bundle
}

Copy-Item -LiteralPath $TauriExe -Destination $DstExe -Force
$sizeMb = [math]::Round((Get-Item -LiteralPath $DstExe).Length / 1MB, 2)
Write-Host "[OK] $DstExe ($sizeMb MB)" -ForegroundColor Green

if (-not $EmbedTools) {
    Write-Host "[提示] 请在 EXE 同级创建 ./bin/ 目录并放入 chdman.exe、rom-converto.exe 及 makeps3iso.exe。" -ForegroundColor DarkGray
}
Write-Host "构建完成！" -ForegroundColor Yellow
