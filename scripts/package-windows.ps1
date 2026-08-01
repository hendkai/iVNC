$ErrorActionPreference = 'Stop'

$repository = Split-Path -Parent $PSScriptRoot
$distRoot = Join-Path $repository 'dist'
$hostTriple = ((rustc -vV) | Where-Object { $_ -like 'host: *' }) -replace '^host: ', ''
$manifest = Join-Path $repository 'Cargo.toml'
$metadata = cargo metadata --locked --manifest-path $manifest --no-deps --format-version 1 | ConvertFrom-Json
$version = ($metadata.packages | Where-Object { $_.name -eq 'ivnc' } | Select-Object -First 1).version
if ([string]::IsNullOrWhiteSpace($version)) {
    throw 'Cannot determine iVNC package version'
}
$packageName = "ivnc-$version-windows-$hostTriple"
$stage = Join-Path $distRoot $packageName
$archive = Join-Path $distRoot "$packageName.zip"

Push-Location $repository
try {
    cargo build --release --locked
    & (Join-Path $PSScriptRoot 'generate-third-party-notices.ps1') | Out-Null
    New-Item -ItemType Directory -Path $distRoot -Force | Out-Null
    if (Test-Path -LiteralPath $stage) {
        $resolvedStage = (Resolve-Path -LiteralPath $stage).Path
        $resolvedDist = (Resolve-Path -LiteralPath $distRoot).Path
        if (-not $resolvedStage.StartsWith($resolvedDist, [System.StringComparison]::OrdinalIgnoreCase)) {
            throw "Refusing to clear package path outside dist: $resolvedStage"
        }
        Remove-Item -LiteralPath $resolvedStage -Recurse -Force
    }
    if (Test-Path -LiteralPath $archive) {
        Remove-Item -LiteralPath $archive -Force
    }
    New-Item -ItemType Directory -Path $stage -Force | Out-Null
    Copy-Item -LiteralPath 'target\release\ivnc.exe' -Destination $stage
    Copy-Item -LiteralPath 'README.md' -Destination $stage
    Copy-Item -LiteralPath 'COMPLIANCE.md' -Destination $stage
    Copy-Item -LiteralPath 'RELEASE_CHECKLIST.md' -Destination $stage
    Copy-Item -LiteralPath 'SECURITY.md' -Destination $stage
    Copy-Item -LiteralPath 'LICENSE.md' -Destination $stage
    Copy-Item -LiteralPath 'THIRD_PARTY_NOTICES.md' -Destination $stage
    Copy-Item -LiteralPath 'assets\ivnc-windows.png' -Destination (Join-Path $stage 'ivnc-icon.png')
    Compress-Archive -LiteralPath $stage -DestinationPath $archive -CompressionLevel Optimal
    Write-Output $archive
}
finally {
    Pop-Location
}
