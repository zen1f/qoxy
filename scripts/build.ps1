[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('qoxy', 'qoxy-app')]
    [string]$Bin,

    [string]$Target = 'x86_64-pc-windows-msvc',

    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'

$targetUpper = $Target.ToUpperInvariant().Replace('-', '_')
[Environment]::SetEnvironmentVariable(
    "CARGO_TARGET_${targetUpper}_RUSTFLAGS",
    '-C target-feature=+crt-static -C strip=symbols',
    'Process'
)

if (-not $env:LIBCLANG_PATH -and (Test-Path 'C:\Program Files\LLVM\bin\libclang.dll')) {
    $env:LIBCLANG_PATH = 'C:\Program Files\LLVM\bin'
}

Write-Host "==> Building $Bin for $Target"
& cargo build --release --locked --target $Target --bin $Bin
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}

$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$binary = Join-Path $targetDir (Join-Path $Target (Join-Path 'release' "$Bin.exe"))
if (-not (Test-Path $binary)) {
    throw "Expected binary not found: $binary"
}

function Find-Dumpbin {
    $cmd = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path $vswhere) {
        $installPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($installPath) {
            $found = Get-ChildItem -Path (Join-Path $installPath 'VC\Tools\MSVC') -Filter 'dumpbin.exe' -Recurse -ErrorAction SilentlyContinue |
                Where-Object { $_.FullName -match 'Hostx64\\x64\\dumpbin\.exe$' } |
                Select-Object -First 1
            if ($found) {
                return $found.FullName
            }
        }
    }

    return $null
}

$dumpbin = Find-Dumpbin
if ($dumpbin) {
    $depsOutput = & $dumpbin /nologo /dependents $binary
    if ($LASTEXITCODE -ne 0) {
        throw "dumpbin failed for $binary"
    }
    Write-Host "==> Dynamic dependencies for ${binary}:"
    $depsOutput | ForEach-Object { Write-Host $_ }

    $forbidden = $depsOutput | Select-String -Pattern '(?i)(VCRUNTIME140|MSVCP140|ucrtbase)\.dll'
    if ($forbidden) {
        throw "Forbidden CRT DLL linked dynamically: $($forbidden -join ', ')"
    }
} else {
    Write-Warning 'dumpbin.exe not found; skipping CRT linkage check'
}

if ($OutDir) {
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
    $dest = Join-Path $OutDir "$Bin.exe"
    Copy-Item -Force -Path $binary -Destination $dest
    Write-Host "==> Copied binary to $dest"
}
