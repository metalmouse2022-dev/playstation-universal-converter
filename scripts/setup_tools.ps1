<#
.SYNOPSIS
    PlayStation 万能转换姬 2.0 外部 CLI 工具链只读检查脚本
    仅做检测提示，不下载、不分发任何第三方二进制或密钥。
#>

$ErrorActionPreference = "SilentlyContinue"
$BinDir = Join-Path $PSScriptRoot "..\bin"

Write-Host "`n=== 检查 bin/ 目录下的外部开源 CLI 工具 ===" -ForegroundColor Yellow
Write-Host "    目标目录: $BinDir" -ForegroundColor DarkGray

$Tools = @(
    @{
        Name     = "chdman.exe"
        Platform = "PS1 / PS2 / PSP"
        Role     = "MAME 0.289 (CHD CD/DVD 编解码与校验)"
        Url      = "https://github.com/mamedev/mame/releases"
    },
    @{
        Name     = "rom-converto.exe"
        Platform = "PS1 / PS2 / PSP / PS3"
        Role     = "v0.28.0 (PBP / CSO / ZSO / CUE / PS3 / 补丁 / 探测引擎)"
        Url      = "https://github.com/DevYukine/rom-converto"
    },
    @{
        Name     = "makeps3iso.exe"
        Platform = "PS3"
        Role     = "ps3iso-utils (PS3 JB 文件夹一键封装为明文解密 ISO)"
        Url      = "https://github.com/bucanero/ps3iso-utils"
    }
)

foreach ($t in $Tools) {
    $candidate = Join-Path $BinDir $t.Name
    if (Test-Path -LiteralPath $candidate) {
        Write-Host ("  [OK]   {0,-18} ({1}) -> {2}" -f $t.Name, $t.Platform, $candidate) -ForegroundColor Green
    } else {
        Write-Host ("  [缺失] {0,-18} ({1}) | {2}" -f $t.Name, $t.Platform, $t.Role) -ForegroundColor Red
        Write-Host ("         上游仓库: {0}" -f $t.Url) -ForegroundColor DarkGray
    }
}
Write-Host "`n[提示] 如需解密加密 PS3 ISO，请在镜像同目录准备合法的 .dkey 文件，或在软件设置中手动指定。" -ForegroundColor DarkGray
Write-Host ""
