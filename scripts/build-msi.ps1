# Builds the installer for Windows: target/package/TrackRust-<version>-windows-x64.msi
#
#   scripts/setup-asio.ps1    once, for the ASIO SDK and libclang
#   scripts/build-msi.ps1
#
# Needs WiX 5 with its extension for user interfaces, and Python. The simplest way to get WiX is
#
#   dotnet tool install --global wix --version 5.0.2
#   wix extension add --global WixToolset.UI.wixext/5.0.2
#
# Otherwise, -Wix is the path of wix.dll or wix.exe, and -UiExtension the path of
# WixToolset.UI.wixext.dll.

param(
    [string]$Wix = 'wix',
    [string]$UiExtension = 'WixToolset.UI.wixext',
    # Uses the program that was built before.
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'

function Invoke-Tool {
    $command, $arguments = $args
    & $command @arguments
    if ($LASTEXITCODE -ne 0) { throw "$command failed with exit code $LASTEXITCODE." }
}

function Read-Text($path) {
    [IO.File]::ReadAllText((Join-Path $root $path)) -replace "`r`n", "`n"
}

$root = Split-Path $PSScriptRoot
Push-Location $root
try {
    if (-not $SkipBuild) {
        Invoke-Tool cargo build --release --locked --features asio
    }
    $metadata = cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json
    $package = $metadata.packages | Where-Object name -eq 'trackrust'
    $output = Join-Path $metadata.target_directory 'package'
    $staging = Join-Path $output 'windows'
    New-Item -ItemType Directory -Force $staging | Out-Null

    $note = Read-Text 'packaging\windows\license-note.txt'
    $text = $note + "`n" + ('-' * 78) + "`n`n" + (Read-Text 'LICENSE')
    [IO.File]::WriteAllText((Join-Path $staging 'LICENSE.txt'), ($text -replace "`n", "`r`n"))
    # The installer only shows RTF. The text is plain ASCII.
    $rtf = $text -replace '([\\{}])', '\$1' -replace "`n", "\par`r`n"
    $rtf = "{\rtf1\ansi\deff0{\fonttbl{\f0\fmodern Consolas;}}\fs16`r`n$rtf}"
    [IO.File]::WriteAllText((Join-Path $staging 'license.rtf'), $rtf, [Text.Encoding]::ASCII)

    Invoke-Tool python scripts/third-party-notices.py x86_64-pc-windows-msvc `
        "$staging\THIRD-PARTY.txt" --features asio

    $msi = Join-Path $output "TrackRust-$($package.version)-windows-x64.msi"
    $command = if ($Wix -like '*.dll') { @('dotnet', $Wix) } else { @($Wix) }
    $command += @(
        'build', 'packaging\windows\trackrust.wxs'
        '-arch', 'x64'
        '-ext', $UiExtension
        '-d', "Version=$($package.version)"
        '-d', "Manufacturer=$($package.authors[0])"
        '-d', "Repository=$($package.repository)"
        '-d', "Program=$($metadata.target_directory)\release\trackrust.exe"
        '-d', "Assets=$root\assets"
        '-d', "Staging=$staging"
        '-pdbtype', 'none'
        '-o', $msi
    )
    Invoke-Tool @command
    Write-Output $msi
}
finally {
    Pop-Location
}
