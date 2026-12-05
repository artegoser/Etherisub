param(
    [Parameter(Mandatory)]
    [ValidateSet('x64', 'arm64')]
    [string]$Architecture
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location (Join-Path $PSScriptRoot '..')

$rustArch = if ($Architecture -eq 'x64') { 'x86_64' } else { 'aarch64' }
$toolchain = "stable-$rustArch-pc-windows-msvc"
rustup toolchain install $toolchain --profile minimal --no-self-update

$kitBin = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$fxc = Get-ChildItem $kitBin -Directory |
    Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object {
        @(
            (Join-Path $_.FullName "$Architecture\fxc.exe")
            (Join-Path $_.FullName 'x64\fxc.exe')
        )
    } | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $fxc) { throw 'The Windows SDK must provide fxc.exe.' }
$env:GPUI_FXC_PATH = $fxc

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vcComponent = if ($Architecture -eq 'arm64') {
    'Microsoft.VisualStudio.Component.VC.Tools.ARM64'
} else {
    'Microsoft.VisualStudio.Component.VC.Tools.x86.x64'
}
$vs = & $vswhere -latest -products '*' -requires $vcComponent -property installationPath
if (-not $vs) { throw 'Visual Studio C++ Build Tools are required.' }
$clang = @(
    (Join-Path $vs "VC\Tools\Llvm\$Architecture\bin")
    (Join-Path $env:ProgramFiles 'LLVM\bin')
) | Where-Object { Test-Path (Join-Path $_ 'libclang.dll') } | Select-Object -First 1
if (-not $clang) { throw 'LLVM must provide libclang.dll for bindgen.' }
$env:LIBCLANG_PATH = $clang

# This ports snapshot provides FFmpeg 9.1 and its MSVC import libraries.
$vcpkg = Join-Path $env:RUNNER_TEMP 'etherisub-vcpkg'
$pin = 'e847a87ca2cf996c461f2c9d58f7ed0c53872649'
git init --quiet $vcpkg
git -C $vcpkg fetch --depth 1 https://github.com/microsoft/vcpkg.git $pin
git -C $vcpkg checkout --quiet --detach FETCH_HEAD
& (Join-Path $vcpkg 'bootstrap-vcpkg.bat') -disableMetrics
$env:VCPKG_ROOT = $vcpkg
$triplet = "$Architecture-windows"
& (Join-Path $vcpkg 'vcpkg.exe') install ffmpeg libass --triplet $triplet --host-triplet $triplet --clean-after-build
$env:FFMPEG_DIR = Join-Path $vcpkg "installed\$triplet"
$bin = Join-Path $env:FFMPEG_DIR 'bin'
$originalPath = $env:Path
$env:Path = "$bin;$originalPath"
cargo "+$toolchain" build --release --locked

$dist = New-Item 'target/dist' -ItemType Directory -Force
$bundle = New-Item (Join-Path $env:RUNNER_TEMP 'Etherisub') -ItemType Directory -Force
Copy-Item 'target/release/etherisub.exe' $bundle
Copy-Item (Join-Path $bin '*.dll') $bundle
Copy-Item LICENSE $bundle
Copy-Item 'assets/tabler/LICENSE' (Join-Path $bundle 'LICENSE-Tabler')
$notices = New-Item (Join-Path $bundle 'Licenses') -ItemType Directory -Force
Get-ChildItem (Join-Path $env:FFMPEG_DIR 'share') -Directory | ForEach-Object {
    $copyright = Join-Path $_.FullName 'copyright'
    if (Test-Path $copyright) { Copy-Item $copyright (Join-Path $notices "$($_.Name).txt") }
}

$redist = Join-Path $vs 'VC\Redist\MSVC'
$crt = Get-ChildItem $redist -Directory |
    Where-Object { $_.Name -match '^\d+\.\d+\.\d+$' } |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object {
        Get-ChildItem (Join-Path $_.FullName $Architecture) -Directory -Filter 'Microsoft.VC*.CRT' -ErrorAction SilentlyContinue
    } | Select-Object -First 1
if (-not $crt) { throw "The $Architecture Visual C++ redistributable DLLs are required." }
Copy-Item (Join-Path $crt.FullName '*.dll') $bundle
if (-not (Get-ChildItem $bundle -Filter '*ass*.dll')) { throw 'The package is missing libass.' }

$env:Path = $originalPath
& (Join-Path $bundle 'etherisub.exe') --version
Compress-Archive -Path $bundle.FullName -DestinationPath (Join-Path $dist "Etherisub-windows-$Architecture.zip") -Force
