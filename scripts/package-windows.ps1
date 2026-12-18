# Builds the self-contained Windows package:
#   dist\ytmusic-rs-v<version>-windows-x64.zip  (+ .sha256)
# Contents (v1.3.1+): ytmusic-rs.exe (static CRT), README.md, LICENSE,
# THIRD_PARTY_NOTICES.txt at the root and the helpers in bin\ (bin\yt-dlp.exe,
# bin\deno.exe), so the only .exe the user sees at the root is the app. yt-dlp and deno come from their official GitHub
# releases and are verified against the published SHA-256 sums (download aborts
# on any mismatch). Re-running reuses verified files cached in dist\vendor.
#
#   powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
param(
    [string]$YtDlpTag = "latest",
    [string]$DenoTag = "latest",
    [switch]$SkipBuild
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$target = 'x86_64-pc-windows-msvc'
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$name = "ytmusic-rs-v$version-windows-x64"
$dist = Join-Path $root 'dist'
$vendor = Join-Path $dist 'vendor'
$stage = Join-Path $dist $name
New-Item -ItemType Directory -Force $vendor | Out-Null

function Get-Release([string]$repo, [string]$tag) {
    $url = if ($tag -eq 'latest') { "https://api.github.com/repos/$repo/releases/latest" } else { "https://api.github.com/repos/$repo/releases/tags/$tag" }
    Invoke-RestMethod -Uri $url -Headers @{ 'User-Agent' = 'ytmusic-rs-packager' }
}
function Get-Asset($release, [string]$assetName, [string]$dir) {
    $asset = $release.assets | Where-Object { $_.name -eq $assetName } | Select-Object -First 1
    if (-not $asset) { throw "asset $assetName not found in $($release.tag_name)" }
    $out = Join-Path $dir $assetName
    if (-not (Test-Path $out)) {
        Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $out -Headers @{ 'User-Agent' = 'ytmusic-rs-packager' }
    }
    $out
}
function Assert-Hash([string]$file, [string]$expected) {
    $actual = (Get-FileHash $file -Algorithm SHA256).Hash.ToLower()
    if ($actual -ne $expected.ToLower()) { Remove-Item $file -Force; throw "SHA-256 mismatch for $file (got $actual, expected $expected)" }
    "  ok  $(Split-Path $file -Leaf)  $actual"
}

# 1) ytmusic-rs.exe (static CRT comes from .cargo\config.toml)
if (-not $SkipBuild) {
    cargo build --release --target $target
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
}
$exe = Join-Path $root "target\$target\release\ytmusic-rs.exe"

# 2) yt-dlp (official sums file: SHA2-256SUMS)
$yt = Get-Release 'yt-dlp/yt-dlp' $YtDlpTag
$ytDir = Join-Path $vendor "yt-dlp-$($yt.tag_name)"
New-Item -ItemType Directory -Force $ytDir | Out-Null
$ytExe = Get-Asset $yt 'yt-dlp.exe' $ytDir
$sums = Get-Asset $yt 'SHA2-256SUMS' $ytDir
$ytHash = (Get-Content $sums | Where-Object { $_ -match '\s\*?yt-dlp\.exe$' } | Select-Object -First 1).Split(' ')[0]
"yt-dlp $($yt.tag_name)"
Assert-Hash $ytExe $ytHash

# 3) deno (official sums file: <asset>.sha256sum)
$dn = Get-Release 'denoland/deno' $DenoTag
$dnDir = Join-Path $vendor "deno-$($dn.tag_name)"
New-Item -ItemType Directory -Force $dnDir | Out-Null
$dnZip = Get-Asset $dn 'deno-x86_64-pc-windows-msvc.zip' $dnDir
$dnSum = Get-Asset $dn 'deno-x86_64-pc-windows-msvc.zip.sha256sum' $dnDir
$dnHash = ([regex]::Match((Get-Content $dnSum -Raw), '[0-9a-fA-F]{64}')).Value
"deno $($dn.tag_name)"
Assert-Hash $dnZip $dnHash
$dnX = Join-Path $dnDir 'x'
Expand-Archive -Force $dnZip $dnX
$dnExe = Join-Path $dnX 'deno.exe'
$sig = Get-AuthenticodeSignature $dnExe
if ($sig.Status -ne 'Valid') { throw "deno.exe Authenticode signature: $($sig.Status)" }
"  ok  deno.exe signed by $($sig.SignerCertificate.Subject)"

# 4) Third-party notices
function Get-Raw([string]$repo, [string]$tag, [string]$path) {
    Invoke-RestMethod -Uri "https://raw.githubusercontent.com/$repo/$tag/$path" -Headers @{ 'User-Agent' = 'ytmusic-rs-packager' }
}
$ytLicense = Get-Raw 'yt-dlp/yt-dlp' $yt.tag_name 'LICENSE'
$ytThird = Get-Raw 'yt-dlp/yt-dlp' $yt.tag_name 'THIRD_PARTY_LICENSES.txt'
$dnLicense = Get-Raw 'denoland/deno' $dn.tag_name 'LICENSE.md'
# libopus (BSD-3-Clause) is compiled statically into ytmusic-rs.exe by opusic-sys
# (feature "opus"): its copyright notice must ship with the binary.
$opusPkg = cargo tree -e normal --target $target --prefix none -i opusic-sys -f '{p}' 2>$null | Select-Object -First 1
$opusNotice = ''
if ($opusPkg -match 'opusic-sys v([0-9.]+)') {
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $copying = Get-ChildItem (Join-Path $cargoHome 'registry\src') -Directory |
        ForEach-Object { Join-Path $_.FullName "opusic-sys-$($Matches[1])\opus\COPYING" } |
        Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $copying) { throw "libopus COPYING not found for opusic-sys $($Matches[1])" }
    $opusNotice = Get-Content -Raw $copying
}
$crates = cargo tree -e normal --target $target --prefix none -f '{p} | {l} | {r}' |
    Where-Object { $_ -and $_ -notmatch '^ytmusic-rs ' -and $_ -notmatch '\(\*\)$' } |
    ForEach-Object { $_ -replace ' \(proc-macro\)', '' } | Sort-Object -Unique
$sep = '=' * 78
$notices = @"
THIRD-PARTY NOTICES - ytmusic-rs $version
$sep
ytmusic-rs is licensed under the Apache License 2.0 (see LICENSE).
This package also redistributes, unmodified, the official Windows x64 builds of
the programs below. Each one keeps its own license, reproduced here.
(pt-BR: este pacote inclui os executaveis oficiais do yt-dlp e do Deno, sem
modificacoes; as licencas de cada um estao abaixo.)

$sep
1. yt-dlp $($yt.tag_name) - bin\yt-dlp.exe
   https://github.com/yt-dlp/yt-dlp
   SHA-256: $ytHash
   License: The Unlicense (public domain). The executable bundles Python and
   other components under their own licenses, listed after the Unlicense text.
$sep
$ytLicense

$ytThird

$sep
2. Deno $($dn.tag_name) - bin\deno.exe
   https://github.com/denoland/deno
   SHA-256 of deno-x86_64-pc-windows-msvc.zip: $dnHash
   License: MIT. Deno embeds V8 and other open source components; their
   licenses are listed in the Deno repository (third_party and Cargo.lock).
$sep
$dnLicense

$sep
3. Rust crates compiled into ytmusic-rs.exe (name version | license | repository)
$sep
$($crates -join "`r`n")
"@
if ($opusNotice) {
    $notices += @"


$sep
4. libopus (via opusic-sys, statically linked into ytmusic-rs.exe for the
   "Economia" quality: Opus/WebM decoding)
   https://opus-codec.org - License: BSD-3-Clause
$sep
$opusNotice
"@
}
# The Japanese readings embedded in ytmusic-rs.exe (lyrics romanization, v2.1.0)
# come from mecab-ipadic: its notice must ship with the binary.
$jaNotice = Get-Content -Raw -Encoding UTF8 (Join-Path $root 'assets\ja-readings.NOTICE.txt')
$notices += @"


$sep
$(if ($opusNotice) { '5' } else { '4' }). mecab-ipadic (Japanese readings embedded in ytmusic-rs.exe)
$sep
$jaNotice
"@

# 5) Stage + zip + checksum
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null
$stageBin = Join-Path $stage 'bin'
New-Item -ItemType Directory -Force $stageBin | Out-Null
Copy-Item $exe, (Join-Path $root 'README.md'), (Join-Path $root 'LICENSE') $stage
Copy-Item $ytExe, $dnExe $stageBin
Set-Content -Path (Join-Path $stage 'THIRD_PARTY_NOTICES.txt') -Value $notices -Encoding UTF8
$zip = Join-Path $dist "$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
# Entries written by hand with '/' separators: Compress-Archive on PowerShell 5.1
# stores 'bin\deno.exe' with a backslash, which non-Windows unzip tools mangle.
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$zs = [IO.Compression.ZipFile]::Open($zip, 'Create')
try {
    Get-ChildItem $stage -Recurse -File | ForEach-Object {
        $entry = $_.FullName.Substring($stage.Length + 1).Replace('\', '/')
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zs, $_.FullName, $entry, 'Optimal')
    }
} finally { $zs.Dispose() }
$zipHash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
"$zipHash  $name.zip" | Set-Content -Path "$zip.sha256" -Encoding ascii -NoNewline
""
"package: $zip ($([math]::Round((Get-Item $zip).Length / 1MB, 1)) MB)"
"sha256:  $zipHash"
Get-ChildItem $stage -Recurse -File | ForEach-Object { "  {0,-26} {1,12:N0} bytes" -f $_.FullName.Substring($stage.Length + 1), $_.Length }

# 6) Clean-extraction check: the zip must hold exactly this layout, and the
#    extracted helpers must run from bin\ (no reparse points, hashes intact).
$check = Join-Path $env:TEMP "ytm-pkg-check-$PID"
if (Test-Path $check) { Remove-Item -Recurse -Force $check }
Expand-Archive $zip $check
$expected = @('LICENSE', 'README.md', 'THIRD_PARTY_NOTICES.txt', 'bin/deno.exe', 'bin/yt-dlp.exe', 'ytmusic-rs.exe')
$got = Get-ChildItem $check -Recurse -File | ForEach-Object { $_.FullName.Substring($check.Length + 1).Replace('\', '/') } | Sort-Object
if (($got -join '|') -ne (($expected | Sort-Object) -join '|')) { throw "unexpected zip layout: $($got -join ', ')" }
$rootExe = @(Get-ChildItem $check -File -Filter *.exe)
if ($rootExe.Count -ne 1) { throw "root must hold only ytmusic-rs.exe" }
if (Get-ChildItem $check -Recurse | Where-Object { $_.Attributes -band [IO.FileAttributes]::ReparsePoint }) { throw "reparse point in package" }
foreach ($pair in @(@('bin\yt-dlp.exe', $ytExe), @('bin\deno.exe', $dnExe))) {
    if ((Get-FileHash (Join-Path $check $pair[0])).Hash -ne (Get-FileHash $pair[1]).Hash) { throw "$($pair[0]) differs from the verified download" }
}
$ytVer = & (Join-Path $check 'bin\yt-dlp.exe') --ignore-config --version
$dnVer = (& (Join-Path $check 'bin\deno.exe') --version | Select-Object -First 1)
if (-not $ytVer -or -not $dnVer) { throw "bundled helpers did not run" }
"layout ok: root = ytmusic-rs.exe + docs; bin\yt-dlp.exe $ytVer; bin\deno.exe $dnVer"
Remove-Item -Recurse -Force $check
