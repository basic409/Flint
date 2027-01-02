#requires -Version 7.3
<#
.SYNOPSIS
    Compile the per-user Windows installer from a verified portable release.
.EXAMPLE
    pwsh -NoProfile -File scripts/build-installer.ps1 -Version 0.1.0-alpha -ValidateOnly
.EXAMPLE
    pwsh -NoProfile -File scripts/build-installer.ps1 -Version 0.1.0-alpha
#>
[CmdletBinding()]
param(
    [ValidatePattern('\A[A-Za-z0-9][A-Za-z0-9._+-]{0,63}\z')]
    [string]$Version = '0.1.0-alpha',
    [switch]$ValidateOnly,
    [string]$MakeNsisPath
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$dist = Join-Path $root 'dist'
$bundleName = "Flint-v$Version-windows-x64"
$stage = Join-Path $dist $bundleName
$setupName = "$bundleName-setup.exe"
$output = Join-Path $dist $setupName
$sums = Join-Path $dist 'SHA256SUMS.txt'
$script = Join-Path $root 'packaging\windows\flint.nsi'

# Check actual directives, not references in comments or error messages.
$source = [IO.File]::ReadAllText($script, [Text.UTF8Encoding]::new($false, $true))
$lines = ($source -replace '(?s)/\*.*?\*/', '') -split '\r?\n' | ForEach-Object { $_.Trim() }
foreach ($define in 'FLINT_VERSION', 'BUNDLE_DIR', 'OUTPUT_FILE', 'PAYLOAD_LIST') {
    if ($lines -cnotcontains "!ifndef $define") {
        throw "Missing installer parameter: $define"
    }
}
foreach ($directive in 'Unicode true', 'RequestExecutionLevel user',
                        'Name "Flint ${FLINT_VERSION}"', 'OutFile "${OUTPUT_FILE}"',
                        '!include "${PAYLOAD_LIST}"', 'File /r "${BUNDLE_DIR}\*"',
                        '!insertmacro CheckPayloadDirectories', 'WriteUninstaller "$INSTDIR\Uninstall.exe"',
                        'Section "Uninstall"', 'Call un.StopFlint', '!insertmacro RemovePayload') {
    if ($lines -cnotcontains $directive) { throw "Missing NSIS directive: $directive" }
}
& (Join-Path $PSScriptRoot 'package-release.ps1') -Version $Version -ValidateOnly

# Compile an exact removal list into the uninstaller. Never interpret a mutable
# manifest from the installation directory or recursively remove an app folder.
$directories = [Collections.Generic.List[string]]::new()
$files = [Collections.Generic.List[string]]::new()
foreach ($item in Get-ChildItem -LiteralPath $stage -Force -Recurse | Sort-Object FullName) {
    $name = [IO.Path]::GetRelativePath($stage, $item.FullName)
    if ($name -match '["$`\r\n*?]' -or $name -eq 'Uninstall.exe') {
        throw 'Unsupported filename in NSIS payload'
    }
    if ($item.PSIsContainer) { $directories.Add($name) } else { $files.Add($name) }
}
$manifest = @(
    '!macro CheckPayloadDirectories'
    '  !insertmacro CheckDirectory "$INSTDIR"'
    foreach ($dir in $directories) { '  !insertmacro CheckDirectory "$INSTDIR\' + $dir + '"' }
    '!macroend'
    '!macro RemovePayload'
    foreach ($name in $files) { '  !insertmacro RemoveFile "$INSTDIR\' + $name + '"' }
    $directories.Reverse()
    foreach ($dir in $directories) { '  RMDir "$INSTDIR\' + $dir + '"' }
    '!macroend'
)
Write-Host "Validated NSIS inputs: $($files.Count) files, $($directories.Count) directories."
if ($ValidateOnly) { return }

if (!$MakeNsisPath) {
    $command = Get-Command makensis.exe -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($command) { $MakeNsisPath = $command.Source }
}
if (!$MakeNsisPath -or !(Test-Path -LiteralPath $MakeNsisPath -PathType Leaf)) {
    throw 'NSIS 3 compiler not found. Install NSIS 3 (choco install nsis), then add its directory to PATH or pass -MakeNsisPath pointing to makensis.exe. Use -ValidateOnly to check inputs without NSIS.'
}
$compiler = (Resolve-Path -LiteralPath $MakeNsisPath).Path
if ((Test-Path -LiteralPath $output) -and
    ((Get-Item -LiteralPath $output -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'The installer output must not be a link'
}

# Keep an existing installer intact on compiler errors. Use temporary names
# for the include, installer and checksums inside the verified output directory.
$id = [Guid]::NewGuid().ToString('N')
$include = Join-Path $dist "$id.nsh"
$pending = Join-Path $dist "$id.exe"
$pendingSums = Join-Path $dist "$id.txt"
try {
    [IO.File]::WriteAllLines($include, [string[]]$manifest, [Text.UTF8Encoding]::new($true))
    & $compiler /V2 /INPUTCHARSET UTF8 "/DFLINT_VERSION=$Version" "/DBUNDLE_DIR=$stage" `
        "/DOUTPUT_FILE=$pending" "/DPAYLOAD_LIST=$include" $script
    if (!(Test-Path -LiteralPath $pending -PathType Leaf) -or
        (Get-Item -LiteralPath $pending).Length -eq 0) {
        throw 'NSIS did not create a non-empty installer'
    }
    $digest = (Get-FileHash -LiteralPath $pending -Algorithm SHA256).Hash.ToLowerInvariant()
    $oldSetup = '\A[a-fA-F0-9]{64} [ *](?:\./)?' + [regex]::Escape($setupName) + '\z'
    $lines = @([IO.File]::ReadLines($sums) | Where-Object { $_ -and $_ -cnotmatch $oldSetup })
    $lines += "$digest  $setupName"
    [IO.File]::WriteAllLines($pendingSums, [string[]]$lines, [Text.UTF8Encoding]::new($false))
    [IO.File]::Move($pending, $output, $true)
    [IO.File]::Move($pendingSums, $sums, $true)
    Write-Host "Created $setupName (SHA256 $($digest.Substring(0, 8))). Updated SHA256SUMS.txt."
} finally {
    foreach ($file in $include, $pending, $pendingSums) {
        if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file -Force }
    }
}
