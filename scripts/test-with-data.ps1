# Runs the whole test suite against your own game files.
#   -Data      client Data folder (contains Map, Object, ...)              -> CABAL_DATA
#   -Samples   folder with original .map files (optional)                  -> CABAL_MAP_SAMPLES
#   -Textures  original texture library (optional)                         -> CABAL_MAP_TEXTURES
# Example: .\scripts\test-with-data.ps1 -Data "D:\Games\Cabal\Data"
param(
    [Parameter(Mandatory = $true)][string]$Data,
    [string]$Samples,
    [string]$Textures
)
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")
$env:CABAL_DATA = $Data
if ($Samples) { $env:CABAL_MAP_SAMPLES = $Samples }
if ($Textures) { $env:CABAL_MAP_TEXTURES = $Textures }
cargo build --release --jobs 8
cargo test --release --jobs 8 --workspace
exit $LASTEXITCODE
