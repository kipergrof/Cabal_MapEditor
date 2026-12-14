# Builds the release binaries and packs dist\CabalMapEditor-<version>-win64.zip
# (executables, README, LICENSE, CHANGELOG, docs). Run from anywhere.
$ErrorActionPreference = "Stop"
$root = Resolve-Path (Join-Path $PSScriptRoot "..")
Set-Location $root
$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
cargo build --release --jobs 8
if ($LASTEXITCODE -ne 0) { throw "build failed" }
$name = "CabalMapEditor-$version-win64"
$stage = Join-Path $root "dist\$name"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item target\release\cabal-map-editor.exe, target\release\cabal-map.exe, README.md, LICENSE, CHANGELOG.md $stage
Copy-Item -Recurse docs (Join-Path $stage "docs")
$zip = Join-Path $root "dist\$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path $stage -DestinationPath $zip
Remove-Item -Recurse -Force $stage
$f = Get-Item $zip
Write-Host ("{0}  {1:N1} MB" -f $f.FullName, ($f.Length / 1MB))
