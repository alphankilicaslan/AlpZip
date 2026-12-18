<#
.SYNOPSIS
  AlpZip'i derler ve AlpZip.exe olarak proje klasörüne kopyalar.
.PARAMETER Version
  Verilirse Cargo.toml içindeki paket sürümünü günceller (ör. -Version 1.0.1).
#>
param(
    [string]$Version = ""
)
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

if ($Version -ne "") {
    if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "Sürüm biçimi 1.2.3 olmalı: $Version" }
    $toml = Get-Content -Raw -Encoding UTF8 "Cargo.toml"
    $new = ([regex]'(?m)^version = "[^"]+"').Replace($toml, "version = `"$Version`"", 1)  # yalnizca [package] surumu
    [IO.File]::WriteAllText("$PSScriptRoot\Cargo.toml", $new, (New-Object Text.UTF8Encoding $false))
    Write-Host "Sürüm $Version olarak ayarlandı."
}

cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build başarısız" }

Copy-Item -Force "target\release\alpzip.exe" "$PSScriptRoot\AlpZip.exe"
$exe = Get-Item "$PSScriptRoot\AlpZip.exe"
Write-Host ("Tamam: {0} ({1:N1} MB)" -f $exe.FullName, ($exe.Length / 1MB))
& $exe.FullName --version
