param(
    [string]$OutputPath = ''
)

$ErrorActionPreference = 'Stop'

function Get-OrdinalSortKey([string]$Value) {
    [BitConverter]::ToString([Text.Encoding]::UTF8.GetBytes($Value)).Replace('-', '')
}

$repository = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $repository 'Cargo.toml'
if ([string]::IsNullOrWhiteSpace($OutputPath)) {
    $OutputPath = Join-Path $repository 'THIRD_PARTY_NOTICES.md'
}
elseif (-not [System.IO.Path]::IsPathRooted($OutputPath)) {
    $OutputPath = Join-Path $repository $OutputPath
}

$metadata = cargo metadata --locked --manifest-path $manifest --format-version 1 | ConvertFrom-Json
$packages = $metadata.packages |
    Where-Object { $null -ne $_.source } |
    Sort-Object { Get-OrdinalSortKey "$($_.name)`0$($_.version)" }

$builder = [System.Text.StringBuilder]::new()
[void]$builder.AppendLine('# iVNC third-party notices')
[void]$builder.AppendLine()
[void]$builder.AppendLine('This file is generated from the dependency graph pinned by `Cargo.lock`.')
[void]$builder.AppendLine('It contains the license metadata and license/notice files distributed by each dependency crate.')
[void]$builder.AppendLine('Do not edit it manually; run `./scripts/generate-third-party-notices.ps1`.')
[void]$builder.AppendLine("External dependency packages: $($packages.Count)")
[void]$builder.AppendLine()

foreach ($package in $packages) {
    $manifestDirectory = Split-Path -Parent $package.manifest_path
    $licenseExpression = if ([string]::IsNullOrWhiteSpace($package.license)) {
        '(license-file; no SPDX expression in package metadata)'
    }
    else {
        $package.license
    }
    [void]$builder.AppendLine("## $($package.name) $($package.version)")
    [void]$builder.AppendLine()
    [void]$builder.AppendLine("License: $licenseExpression")
    if (-not [string]::IsNullOrWhiteSpace($package.repository)) {
        [void]$builder.AppendLine("Source: $($package.repository)")
    }
    [void]$builder.AppendLine()

    $licensePaths = @()
    if (-not [string]::IsNullOrWhiteSpace($package.license_file)) {
        $licensePaths += Join-Path $manifestDirectory $package.license_file
    }
    $licensePaths += Get-ChildItem -LiteralPath $manifestDirectory -File -Recurse |
        Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|COPYRIGHT|NOTICE|OFL)([-._].*)?$' } |
        Select-Object -ExpandProperty FullName
    $seenLicensePaths = [Collections.Generic.HashSet[string]]::new(
        [StringComparer]::OrdinalIgnoreCase
    )
    $licensePaths = @($licensePaths |
        Sort-Object { Get-OrdinalSortKey $_.Replace('\', '/').ToLowerInvariant() } |
        Where-Object { $seenLicensePaths.Add($_.Replace('\', '/')) })
    if ($licensePaths.Count -eq 0) {
        [void]$builder.AppendLine('The published crate archive contains no separate license file; the declared license expression and source URL above apply.')
        [void]$builder.AppendLine()
        continue
    }

    foreach ($licensePath in $licensePaths) {
        if (-not (Test-Path -LiteralPath $licensePath -PathType Leaf)) {
            throw "Missing license file for $($package.name): $licensePath"
        }
        $fileName = $licensePath.Substring($manifestDirectory.Length).TrimStart([char[]]'\/').Replace('\', '/')
        $text = [System.IO.File]::ReadAllText($licensePath)
        $text = $text.Replace("`r`n", "`n").Replace("`r", "`n").TrimEnd()
        [void]$builder.AppendLine("----- BEGIN $fileName -----")
        [void]$builder.AppendLine($text)
        [void]$builder.AppendLine("----- END $fileName -----")
        [void]$builder.AppendLine()
    }
}

$normalized = $builder.ToString().Replace("`r`n", "`n").Replace("`r", "`n")
[System.IO.File]::WriteAllText($OutputPath, $normalized, [System.Text.UTF8Encoding]::new($false))
Write-Output $OutputPath
