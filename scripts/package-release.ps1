#requires -Version 7.3
<#
.SYNOPSIS
    Build the Windows x64 portable bundle and verify its archive and checksums.
.EXAMPLE
    pwsh -NoProfile -File scripts/package-release.ps1 -Version 0.1.0-alpha
.EXAMPLE
    pwsh -NoProfile -File scripts/package-release.ps1 -Version 0.1.1-alpha -SkipBuild -DryRun
.EXAMPLE
    pwsh -NoProfile -File scripts/package-release.ps1 -ValidateOnly
#>
[CmdletBinding(DefaultParameterSetName = 'Build')]
param(
    [ValidatePattern('\A[A-Za-z0-9][A-Za-z0-9._+-]{0,63}\z')]
    [string]$Version = '0.1.0-alpha',
    [Parameter(ParameterSetName = 'Build')][switch]$SkipBuild,
    [Parameter(ParameterSetName = 'Build')][switch]$DryRun,
    [Parameter(ParameterSetName = 'Verify', Mandatory)][switch]$ValidateOnly
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$DesktopDir = Join-Path $RepoRoot 'apps\desktop'
$DesktopRelease = Join-Path $DesktopDir 'build\windows\x64\runner\Release'
$RustRelease = Join-Path $RepoRoot 'target\release'
$DistDir = Join-Path $RepoRoot 'dist'
$BundleName = "Flint-v$Version-windows-x64"
$StageDir = Join-Path $DistDir $BundleName
$ZipPath = Join-Path $DistDir "$BundleName.zip"
$SumsPath = Join-Path $DistDir 'SHA256SUMS.txt'
$Runtime = @(
    'flint.exe', 'flint_pipe.dll', 'flutter_windows.dll',
    'data/app.so', 'data/icudtl.dat', 'data/flutter_assets/AssetManifest.bin'
)
$Documents = @('LICENSE', 'README.md', 'SECURITY.md')
$Required = $Runtime + $Documents + @('flint-daemon.exe', 'bin/flint.exe')

function Assert-PlainPath([string]$Path) {
    $item = Get-Item -LiteralPath $Path -Force
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Unexpected link in package inputs or outputs: $($item.Name)"
    }
}

function Assert-ReleaseFiles([string]$Root, [string[]]$Names) {
    foreach ($name in $Names) {
        $path = Join-Path $Root $name
        if (!(Test-Path -LiteralPath $path -PathType Leaf) -or
            (Get-Item -LiteralPath $path).Length -eq 0) {
            throw "Missing or empty release file: $name"
        }
        Assert-PlainPath $path
    }
}

function Invoke-ReleaseBuild {
    # Keep the caller's build environment intact, including on native failures.
    $saved = @{}
    foreach ($key in 'CARGO_ENCODED_RUSTFLAGS','CFLAGS_x86_64_pc_windows_msvc',
                     'MSBUILDDISABLENODEREUSE','PATH','PUB_CACHE','FLINT_RELEASE_VERSION') {
        $saved[$key] = [Environment]::GetEnvironmentVariable($key)
    }
    Push-Location -LiteralPath $RepoRoot
    try {
        Write-Host 'Building path-remapped Rust binaries (daemon and CLI)...'
        $env:FLINT_RELEASE_VERSION = $Version
        $env:CARGO_ENCODED_RUSTFLAGS = @(
            "--remap-path-prefix=$env:USERPROFILE=/user"
            "--remap-path-prefix=$RepoRoot=/flint"
            '-C', 'link-arg=/Brepro'
        ) -join [char]31
        $env:CFLAGS_x86_64_pc_windows_msvc = "/experimental:deterministic /pathmap:$env:USERPROFILE=/user /pathmap:$RepoRoot=/flint"
        cargo build --release --locked -p flint-daemon -p flint-cli

        Write-Host 'Building Flutter Windows Release...'
        Set-Location -LiteralPath $DesktopDir
        $env:MSBUILDDISABLENODEREUSE = '1'
        $localFlutter = Join-Path $RepoRoot 'target\flutter-sdk-3.50.4\flutter\bin'
        if (Test-Path -LiteralPath (Join-Path $localFlutter 'flutter.bat') -PathType Leaf) {
            $env:PATH = "$localFlutter;$env:PATH"
            $env:PUB_CACHE = Join-Path $RepoRoot 'target\flutter-pub'
        }
        flutter pub get --enforce-lockfile
        flutter build windows --release --no-pub
    } finally {
        Pop-Location
        foreach ($key in $saved.Keys) {
            [Environment]::SetEnvironmentVariable($key, $saved[$key])
        }
    }
}

function Get-BundleInventory([Collections.Generic.HashSet[string]]$Directories) {
    Assert-PlainPath $StageDir
    $files = [Collections.Specialized.OrderedDictionary]::new([StringComparer]::Ordinal)
    foreach ($item in Get-ChildItem -LiteralPath $StageDir -Recurse -Force | Sort-Object FullName) {
        Assert-PlainPath $item.FullName
        $name = [IO.Path]::GetRelativePath($DistDir, $item.FullName).Replace('\', '/')
        if ($item.PSIsContainer) {
            if ($null -ne $Directories) { [void]$Directories.Add("$name/") }
        } else {
            $files.Add($name, $item)
        }
    }
    Assert-ReleaseFiles $StageDir $Required
    return $files
}

function Test-ReleaseArchive {
    if (!(Test-Path -LiteralPath $ZipPath -PathType Leaf)) {
        throw "Missing portable archive: $BundleName.zip. Run scripts/package-release.ps1 -Version $Version first."
    }
    Assert-ReleaseFiles $DistDir @("$BundleName.zip", 'SHA256SUMS.txt')
    $directories = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $files = Get-BundleInventory $directories
    $hashes = [hashtable]::new([StringComparer]::Ordinal)
    $reader = [IO.File]::OpenText($SumsPath)
    try {
        while ($null -ne ($line = $reader.ReadLine())) {
            if (!$line.Length) { continue }
            if ($line -cnotmatch '\A([a-fA-F0-9]{64}) [ *](?:\./)?(.+)\z' -or $hashes.ContainsKey($Matches[2])) {
                throw 'Invalid or duplicate entry in SHA256SUMS.txt'
            }
            $hashes.Add($Matches[2], $Matches[1])
        }
    } finally {
        $reader.Dispose()
    }
    $zipHash = (Get-FileHash -LiteralPath $ZipPath -Algorithm SHA256).Hash
    if ($hashes["$BundleName.zip"] -ne $zipHash) { throw 'Portable archive checksum mismatch' }
    $archive = [IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        foreach ($entry in $archive.Entries) {
            $name = $entry.FullName
            if ($name.EndsWith('/')) {
                if ($entry.Length -ne 0 -or !$directories.Remove($name)) {
                    throw 'Unexpected or duplicate archive directory'
                }
                continue
            }
            if (!$files.Contains($name)) { throw 'Unexpected or duplicate archive entry' }
            if ($entry.Length -ne $files[$name].Length) { throw "Bundle size mismatch: $name" }
            $disk = (Get-FileHash -LiteralPath $files[$name].FullName -Algorithm SHA256).Hash
            $stream = $entry.Open()
            try {
                $packed = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash
            } finally {
                $stream.Dispose()
            }
            if ($packed -ne $disk -or $hashes[$name] -ne $disk) {
                throw "Bundle checksum mismatch: $name"
            }
            $files.Remove($name)
            $hashes.Remove($name)
        }
    } finally {
        $archive.Dispose()
    }
    $hashes.Remove("$BundleName.zip")
    $setupName = "$BundleName-setup.exe"
    if ($hashes.ContainsKey($setupName)) {
        Assert-ReleaseFiles $DistDir @($setupName)
        $setupHash = (Get-FileHash -LiteralPath (Join-Path $DistDir $setupName) -Algorithm SHA256).Hash
        if ($hashes[$setupName] -ne $setupHash) { throw 'Installer checksum mismatch' }
        $hashes.Remove($setupName)
        Write-Host "Verified $setupName (SHA256 $($setupHash.Substring(0, 8)))."
    }
    if ($files.Count -or $hashes.Count) { throw 'Archive, staging directory and checksum list differ' }
    Write-Host "Verified $BundleName.zip (SHA256 $($zipHash.Substring(0, 8))) and all bundled files."
}

foreach ($path in $DistDir, $StageDir, $ZipPath, $SumsPath) {
    if (Test-Path -LiteralPath $path) { Assert-PlainPath $path }
}
if ($ValidateOnly) {
    Test-ReleaseArchive
    return
}
if ($DryRun -and !$SkipBuild) {
    Write-Host "Plan: build Rust and Flutter, stage $BundleName, create and verify ZIP and SHA256SUMS.txt."
    return
}
if (!$SkipBuild) { Invoke-ReleaseBuild }
Assert-ReleaseFiles $DesktopRelease $Runtime
Assert-ReleaseFiles $RustRelease @('flint-daemon.exe', 'flint.exe')
Assert-ReleaseFiles $RepoRoot $Documents
$embedded = & (Join-Path $RustRelease 'flint-daemon.exe') release-version
if ($embedded -cne $Version) {
    throw "Daemon release version '$embedded' differs from '$Version'. Rebuild with FLINT_RELEASE_VERSION set to the requested version."
}

# Ship runtime files only. Ignore import libraries, debug symbols and a stale daemon in the runner.
$inputs = [ordered]@{
    'flint.exe' = Join-Path $DesktopRelease 'flint.exe'
    'flint-daemon.exe' = Join-Path $RustRelease 'flint-daemon.exe'
    'bin/flint.exe' = Join-Path $RustRelease 'flint.exe'
}
$nativeAssets = Join-Path $DesktopRelease 'native_assets.json'
if ((Test-Path -LiteralPath $nativeAssets -PathType Leaf) -and (Get-Item -LiteralPath $nativeAssets).Length -gt 0) {
    Assert-PlainPath $nativeAssets
    $inputs.Add('native_assets.json', $nativeAssets)
}
foreach ($doc in $Documents) { $inputs.Add($doc, (Join-Path $RepoRoot $doc)) }
$data = Join-Path $DesktopRelease 'data'
Assert-PlainPath $data
$assets = @(Get-ChildItem -LiteralPath $DesktopRelease -File -Filter '*.dll')
$assets += Get-ChildItem -LiteralPath $data -Recurse -Force
foreach ($item in $assets) {
    Assert-PlainPath $item.FullName
    if (!$item.PSIsContainer) {
        $name = [IO.Path]::GetRelativePath($DesktopRelease, $item.FullName).Replace('\', '/')
        $inputs.Add($name, $item.FullName)
    }
}
if ($DryRun) {
    Write-Host "Validated $($inputs.Count) build inputs. No files written."
    return
}

# Never recursively delete a previous bundle. Reject unexpected files before copying.
if (Test-Path -LiteralPath $StageDir) {
    foreach ($item in Get-ChildItem -LiteralPath $StageDir -Recurse -Force) {
        Assert-PlainPath $item.FullName
        $name = [IO.Path]::GetRelativePath($StageDir, $item.FullName).Replace('\', '/')
        if (!$item.PSIsContainer -and !$inputs.Contains($name)) {
            throw 'Stale files in staging directory. Use a clean release directory or a new version.'
        }
    }
}
foreach ($name in $inputs.Keys) {
    $destination = Join-Path $StageDir $name
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($destination))
    [IO.File]::Copy($inputs[$name], $destination, $true)
}
$inventory = Get-BundleInventory
if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath }
[IO.Compression.ZipFile]::CreateFromDirectory($StageDir, $ZipPath, 'Optimal', $true)
$checksums = foreach ($name in @("$BundleName.zip") + @($inventory.Keys)) {
    $digest = (Get-FileHash -LiteralPath (Join-Path $DistDir $name) -Algorithm SHA256).Hash
    "$($digest.ToLowerInvariant())  $name"
}
[IO.File]::WriteAllLines($SumsPath, [string[]]$checksums, [Text.UTF8Encoding]::new($false))
Test-ReleaseArchive
