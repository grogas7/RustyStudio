# Downloads what `cargo build --features asio` needs into third_party/ (git-ignored):
# the Steinberg ASIO SDK, used under its GPLv3 option, and libclang for bindgen.
# .cargo/config.toml points the build at both. Needs no admin rights.

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'  # Downloads are far slower with it.

$sdkUrl = 'https://download.steinberg.net/sdk_downloads/ASIO-SDK_2.3.5_2026-12-10.zip'
$sdkHash = 'ef5c3d2d6ce0ee83adfd90dad9fc1c77a7e0e82e46218312ff610919503d8da6'
$clangIndex = 'https://pypi.org/pypi/libclang/18.1.1/json'
$clangHash = '4dd2d3b82fab35e2bf9ca717d7b63ac990a3519c7e312f19fa8e86dcc712f7fb'

$root = Join-Path (Split-Path $PSScriptRoot) 'third_party'
$sdk = Join-Path $root 'asio-sdk'
$clang = Join-Path $root 'libclang'
$temp = Join-Path $root 'download'

foreach ($dir in $sdk, $clang, $temp) {
    if (Test-Path $dir) { throw "$dir already exists. Delete it to set up again." }
}
New-Item -ItemType Directory $clang, $temp | Out-Null

function Get-Archive($url, $hash, $name) {
    $zip = Join-Path $temp "$name.zip"
    Invoke-WebRequest $url -OutFile $zip -UseBasicParsing
    if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $hash) {
        throw "The download from $url does not match its expected hash."
    }
    Expand-Archive $zip (Join-Path $temp $name)
}

try {
    Get-Archive $sdkUrl $sdkHash 'sdk'
    Move-Item (Join-Path $temp 'sdk\ASIOSDK') $sdk

    # SDK 2.3.5 includes some headers relative to its root, which asio-sys 0.4 does
    # not search. Forward them from host/, which it does search.
    $forwards = @{
        'host\common\combase.h'   = '../../common/combase.h'
        'host\common\iasiodrv.h'  = '../../common/iasiodrv.h'
        'host\host\asiodrivers.h' = '../asiodrivers.h'
        'host\host\pc\asiolist.h' = '../../pc/asiolist.h'
    }
    foreach ($file in $forwards.Keys) {
        $path = Join-Path $sdk $file
        New-Item -ItemType Directory -Force (Split-Path $path) | Out-Null
        Set-Content $path "#include `"$($forwards[$file])`"" -Encoding Ascii
    }

    $wheel = (Invoke-RestMethod $clangIndex).urls |
        Where-Object filename -like '*win_amd64.whl' | Select-Object -First 1
    Get-Archive $wheel.url $clangHash 'libclang'
    Get-ChildItem (Join-Path $temp 'libclang') -Recurse -Include 'libclang.dll', 'LICENSE.TXT' |
        Move-Item -Destination $clang
}
finally {
    Remove-Item $temp -Recurse -Force
}
Write-Output "Ready. Build with: cargo build --features asio"
