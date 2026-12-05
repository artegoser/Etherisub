param(
    [Parameter(Mandatory)]
    [ValidateSet('x64', 'arm64')]
    [string]$Architecture
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location (Join-Path $PSScriptRoot '..')

# This ports snapshot provides FFmpeg 9.1 and its MSVC import libraries.
$vcpkg = Join-Path $env:RUNNER_TEMP 'etherisub-vcpkg'
$pin = 'e847a87ca2cf996c461f2c9d58f7ed0c53872649'
git init --quiet $vcpkg
git -C $vcpkg fetch --depth 1 https://github.com/microsoft/vcpkg.git $pin
git -C $vcpkg checkout --quiet --detach FETCH_HEAD
& (Join-Path $vcpkg 'bootstrap-vcpkg.bat') -disableMetrics
$env:VCPKG_ROOT = $vcpkg
$triplet = "$Architecture-windows"
$overlay = New-Item (Join-Path $env:RUNNER_TEMP 'etherisub-vcpkg-triplets') -ItemType Directory -Force
$releaseTriplet = Join-Path $overlay "$triplet.cmake"
Copy-Item (Join-Path $vcpkg "triplets\$triplet.cmake") $releaseTriplet
Add-Content $releaseTriplet "`nset(VCPKG_BUILD_TYPE release)"
$ffmpeg = if ($Architecture -eq 'x64') { 'ffmpeg[nvcodec]' } else { 'ffmpeg' }
& (Join-Path $vcpkg 'vcpkg.exe') install $ffmpeg libass --triplet $triplet --host-triplet $triplet `
    "--overlay-triplets=$($overlay.FullName)" --clean-after-build
