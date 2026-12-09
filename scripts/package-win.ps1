[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('qoxy', 'qoxy-app')]
    [string]$Bin,

    [Parameter(Mandatory = $true)]
    [string]$Binary,

    [Parameter(Mandatory = $true)]
    [string]$Version,

    [Parameter(Mandatory = $true)]
    [string]$OutDir,

    [string]$Arch = 'x86_64'
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path $Binary)) {
    throw "Binary not found: $Binary"
}

$resolvedBinary = (Resolve-Path $Binary).Path
$cleanVersion = $Version -replace '^v', ''
$numericVersion = if ($cleanVersion -match '^(\d+\.\d+\.\d+(?:\.\d+)?)') { $Matches[1] } else { '0.0.0.0' }

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$resolvedOutDir = (Resolve-Path $OutDir).Path

if ($Bin -eq 'qoxy') {
    $tempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("qoxy-pkg-" + [System.Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $tempDir | Out-Null
    try {
        Copy-Item -Force -Path $resolvedBinary -Destination (Join-Path $tempDir 'qoxy.exe')
        $zipPath = Join-Path $resolvedOutDir "qoxy-$cleanVersion-windows-$Arch.zip"
        if (Test-Path $zipPath) {
            Remove-Item -Force $zipPath
        }
        Compress-Archive -Path (Join-Path $tempDir 'qoxy.exe') -DestinationPath $zipPath -CompressionLevel Optimal
        Write-Host "==> Created $zipPath"
    } finally {
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $tempDir
    }
    exit 0
}

function Find-Iscc {
    $cmd = Get-Command iscc.exe -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    $candidates = @(
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
    )
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path $candidate)) {
            return $candidate
        }
    }

    throw 'Inno Setup compiler (ISCC.exe) not found'
}

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoRoot = (Resolve-Path (Join-Path $scriptDir '..')).Path
$issFile = Join-Path $repoRoot 'packaging\windows\qoxy-app.iss'
if (-not (Test-Path $issFile)) {
    throw "Inno Setup script not found: $issFile"
}

$iscc = Find-Iscc
$baseName = "qoxy-app-$cleanVersion-windows-$Arch-setup"

& $iscc `
    "/DMyAppVersion=$cleanVersion" `
    "/DMyAppNumericVersion=$numericVersion" `
    "/DMyBinaryPath=$resolvedBinary" `
    "/O$resolvedOutDir" `
    "/F$baseName" `
    $issFile

if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}

Write-Host "==> Created $(Join-Path $resolvedOutDir "$baseName.exe")"
