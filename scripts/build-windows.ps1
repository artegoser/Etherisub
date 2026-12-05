param(
    [Parameter(Mandatory)]
    [ValidateSet('x64', 'arm64')]
    [string]$Architecture
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location (Join-Path $PSScriptRoot '..')

$compilerSetup = Join-Path $env:RUNNER_TEMP 'innosetup-6.7.4.exe'
$compilerDir = Join-Path $env:RUNNER_TEMP 'etherisub-inno-setup'
$compilerUrl = 'https://github.com/jrsoftware/issrc/releases/download/is-6_7_4/innosetup-6.7.4.exe'
$compilerHash = 'a549929319f9120716677c685535ca4671e4b937b5fdc87e2585f32d8eb30e8c'
Invoke-WebRequest -Uri $compilerUrl -OutFile $compilerSetup
if ((Get-FileHash $compilerSetup -Algorithm SHA256).Hash -ne $compilerHash) {
    throw 'The Inno Setup download does not match its release checksum.'
}
$compilerInstall = Start-Process -FilePath $compilerSetup -Wait -PassThru `
    -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR=`"$compilerDir`""
if ($compilerInstall.ExitCode -ne 0) { throw "Inno Setup installation failed ($($compilerInstall.ExitCode))." }

$rustArch = if ($Architecture -eq 'x64') { 'x86_64' } else { 'aarch64' }
$toolchain = "stable-$rustArch-pc-windows-msvc"
if ($env:RUSTUP_TOOLCHAIN -ne $toolchain) {
    rustup toolchain install $toolchain --profile minimal --no-self-update
}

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
$overlay = New-Item (Join-Path $env:RUNNER_TEMP 'etherisub-vcpkg-triplets') -ItemType Directory -Force
$releaseTriplet = Join-Path $overlay "$triplet.cmake"
Copy-Item (Join-Path $vcpkg "triplets\$triplet.cmake") $releaseTriplet
Add-Content $releaseTriplet "`nset(VCPKG_BUILD_TYPE release)"
& (Join-Path $vcpkg 'vcpkg.exe') install ffmpeg libass --triplet $triplet --host-triplet $triplet `
    "--overlay-triplets=$($overlay.FullName)" --clean-after-build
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

$appVersion = (cargo "+$toolchain" metadata --no-deps --format-version 1 --locked | ConvertFrom-Json).packages[0].version
$targetOs = if ($Architecture -eq 'x64') { 'x64os' } else { 'arm64' }
$installerName = "Etherisub-windows-$Architecture-setup"
& (Join-Path $compilerDir 'ISCC.exe') "/DAppVersion=$appVersion" "/DTargetOs=$targetOs" `
    "/DBundleDir=$($bundle.FullName)" "/O$($dist.FullName)" "/F$installerName" `
    (Join-Path $PSScriptRoot 'windows-installer.iss')

if ($env:GITHUB_ACTIONS -eq 'true') {
    $installer = Join-Path $dist "$installerName.exe"
    $installDir = Join-Path $env:RUNNER_TEMP 'Etherisub installed'
    $silentOptions = '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART'
    $install = Start-Process -FilePath $installer -Wait -PassThru `
        -ArgumentList "$silentOptions /DIR=`"$installDir`""
    if ($install.ExitCode -ne 0) { throw "Etherisub installation failed ($($install.ExitCode))." }
    try {
        if (-not (Get-ChildItem $installDir -Filter '*ass*.dll')) { throw 'The installed app is missing libass.' }
        & (Join-Path $installDir 'etherisub.exe') --version
    } finally {
        $uninstall = Start-Process -FilePath (Join-Path $installDir 'unins000.exe') -Wait -PassThru `
            -ArgumentList $silentOptions
        if ($uninstall.ExitCode -ne 0) { throw "Etherisub uninstall failed ($($uninstall.ExitCode))." }
    }
    if (Test-Path (Join-Path $installDir 'etherisub.exe')) { throw 'The uninstaller left the executable installed.' }
}
