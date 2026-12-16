# 跑一个探针脚本: .\run.ps1 <hwnd> <probe.js> [mode]   (__MODE__ 占位替换成 mode; 经 tools\lab\lab.js 进页面执行)
# hwnd 用 ..\..\..\tools\lab 的 list 方式或 pla-ui 日志查; 只在 model1 等开发文档上跑, 见 docs\DESIGN-assembly-explode.md §6。
param([string]$hwnd, [string]$file, [string]$mode = '')
$tmp = Join-Path $env:TEMP ("pla_p0_" + [IO.Path]::GetFileName($file))
[IO.File]::WriteAllText($tmp, [IO.File]::ReadAllText((Resolve-Path $file)).Replace('__MODE__', $mode))
node (Join-Path $PSScriptRoot '..\lab.js') $hwnd $tmp