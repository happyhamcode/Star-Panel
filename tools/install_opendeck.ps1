# Install (or update) the Star-Panel OpenDeck plugin on Windows.
#
#   powershell -ExecutionPolicy Bypass -File tools\install_opendeck.ps1 [path\to\star-panel.exe]
#
# Copies the plugin folder, the keycap icons and the program into
# %APPDATA%\opendeck\plugins\com.scforge.netmon.sdPlugin (the plugin's internal ID, under which
# OpenDeck keeps your placed keys). Restart OpenDeck afterwards.
# From the ready-made Windows package, run it from inside the unpacked folder.
$ErrorActionPreference = "Stop"
$here = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$src  = Join-Path $here "opendeck\com.scforge.netmon.sdPlugin"
$dest = Join-Path $env:APPDATA "opendeck\plugins\com.scforge.netmon.sdPlugin"
$bin  = if ($args.Count -gt 0) { $args[0] } else {
    @( (Join-Path $here "target\x86_64-pc-windows-gnu\release\star-panel.exe"),
       (Join-Path $here "target\release\star-panel.exe"),
       (Join-Path $here "star-panel.exe") ) | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $bin -or -not (Test-Path $bin)) { throw "star-panel.exe not found: build it first or pass its path" }

New-Item -ItemType Directory -Force -Path $dest | Out-Null
Copy-Item -Recurse -Force (Join-Path $src "*") $dest
foreach ($set in @("mfd", "mfd_steel", "mfd_hud", "mfd_crt", "mfd_modern")) {   # keycaps: Industrial and the other deck styles
    $from = Join-Path $here "data\$set"
    if (Test-Path $from) {
        New-Item -ItemType Directory -Force -Path (Join-Path $dest $set) | Out-Null
        foreach ($f in Get-ChildItem (Join-Path $from "*.webp")) {   # a PNG of the same picture from before 1.0.0 goes
            Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path (Join-Path $dest $set) ($f.BaseName + ".png"))
            Copy-Item -Force $f.FullName (Join-Path $dest $set)
        }
    }
}
New-Item -ItemType Directory -Force -Path (Join-Path $dest "bin") | Out-Null
Copy-Item -Force $bin (Join-Path $dest "bin\star-panel.exe")
$old = Join-Path $dest "bin\sc-netmon.exe"                       # the program's old name
if (Test-Path $old) { Remove-Item -Force $old }
$map = Join-Path $here "harvestable_map.html"
if (Test-Path $map) { Copy-Item -Force $map (Join-Path $dest "harvestable_map.html") }
Write-Host "installed to $dest"
# keys placed with the old single actions move to the grouped ones (needs OpenDeck closed)
& (Join-Path $dest "bin\star-panel.exe") --migrate-deck
Write-Host "restart OpenDeck, then find the keys under the 'Star-Panel' category"
