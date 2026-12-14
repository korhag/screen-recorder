param([ValidateSet('install','uninstall')][string]$Action)
$ErrorActionPreference = 'Stop'

function Install-RecorderDependency([string]$Package, [string[]]$Options = @()) {
    if (-not (Get-Command winget.exe -ErrorAction SilentlyContinue)) {
        throw "Install $Package manually or install App Installer for winget, then retry."
    }
    Write-Host "Installing $Package..."
    & winget.exe install --id $Package --exact --source winget --accept-source-agreements --accept-package-agreements @Options
    if ($LASTEXITCODE -ne 0) { throw "Could not install $Package. Check the installer output and retry." }
}

function Find-RecorderPython {
    $candidates = @("$env:LOCALAPPDATA\Programs\Python\Python312\python.exe")
    $candidates += @(Get-Command python.exe,py.exe -All -ErrorAction SilentlyContinue |
        Where-Object { $_.Source -notlike '*\Microsoft\WindowsApps\python.exe' } |
        Select-Object -ExpandProperty Source)
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate) {
            $path = & $candidate -I -c 'import sys, tkinter, pip; assert sys.version_info >= (3,10); print(sys.executable)'
            if ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath (Join-Path (Split-Path $path) pythonw.exe))) {
                return $path
            }
        }
    }
}

$python = Find-RecorderPython
if (-not $python -and $Action -eq 'install') {
    Install-RecorderDependency Python.Python.3.12 @('--scope','user')
    $python = Find-RecorderPython
}
if (-not $python) { throw 'Python 3.10+ with Tk and pip is required.' }

if ($Action -eq 'install') {
    $vswhere = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not ((Test-Path $vswhere) -and (& $vswhere -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath))) {
        Install-RecorderDependency Microsoft.VisualStudio.2022.BuildTools @('--override','--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended')
    }
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
    if (-not (Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
        Install-RecorderDependency Rustlang.Rustup
    }
}
& $python -I "$PSScriptRoot\launcher.py" $Action
exit $LASTEXITCODE
