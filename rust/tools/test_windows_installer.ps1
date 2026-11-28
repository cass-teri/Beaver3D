param([Parameter(Mandatory = $true)][string]$Installer)
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$installerPath = (Resolve-Path -LiteralPath $Installer).Path
$uninstallKey = 'HKCU:/Software/Microsoft/Windows/CurrentVersion/Uninstall/{409747A9-D4CA-41AF-902A-728DB35388F1}_is1'
if (Test-Path -LiteralPath $uninstallKey) {
    throw 'Beaver3D is already installed for this user. Verify in a separate Windows user account.'
}
$verificationRoot = Join-Path $repoRoot ('rust/target/Installer Verification ' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $verificationRoot | Out-Null
$applicationDirectory = Join-Path $verificationRoot 'Beaver3D'
$previousPython = $env:BEAVER_USD_PYTHON
try {
    $installLog = Join-Path $verificationRoot 'install.log'
    $process = Start-Process -FilePath $installerPath -ArgumentList @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/NOICONS',('/DIR="' + $applicationDirectory + '"'),('/LOG="' + $installLog + '"')) -WindowStyle Hidden -PassThru -Wait
    if ($process.ExitCode -ne 0) { throw "Installation failed: $($process.ExitCode). See $installLog" }
    $manifest = Get-Content -LiteralPath (Join-Path $applicationDirectory 'build-info.json') -Raw | ConvertFrom-Json
    foreach ($file in $manifest.files.PSObject.Properties) {
        $actual = (Get-FileHash -LiteralPath (Join-Path $applicationDirectory $file.Name) -Algorithm SHA256).Hash
        if ($actual -ne $file.Value) { throw "Installed file differs from manifest: $($file.Name)" }
    }
    Write-Output "Verified $(@($manifest.files.PSObject.Properties).Count) payload file hashes."
    & (Join-Path $applicationDirectory 'runtime/python/python.exe') -I -B -c "import sys; from pxr import Usd; import PyOpenColorIO, numpy, PIL, png; print(sys.executable); print('OpenUSD', Usd.GetVersion(), 'OpenColorIO', PyOpenColorIO.GetVersion())"
    if ($LASTEXITCODE -ne 0) { throw 'Installed Python runtime failed.' }
    Remove-Item Env:BEAVER_USD_PYTHON -ErrorAction SilentlyContinue
    foreach ($fixture in @('rust/tests/fixtures/OpenPBRStudy/OpenPBRStudy.usda', 'TestAssets/StudioRobot/StudioRobot.usdc')) {
        # A pipeline makes PowerShell wait for a GUI-subsystem executable.
        & (Join-Path $applicationDirectory 'Beaver3D.exe') --benchmark-usd (Join-Path $repoRoot $fixture) | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "Installed application import failed: $fixture" }
    }
} finally {
    if ($null -eq $previousPython) {
        Remove-Item Env:BEAVER_USD_PYTHON -ErrorAction SilentlyContinue
    } else {
        $env:BEAVER_USD_PYTHON = $previousPython
    }
    $uninstaller = Join-Path $applicationDirectory 'unins000.exe'
    if (Test-Path -LiteralPath $uninstaller) {
        $uninstallLog = Join-Path $verificationRoot 'uninstall.log'
        $process = Start-Process -FilePath $uninstaller -ArgumentList @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',('/LOG="' + $uninstallLog + '"')) -WindowStyle Hidden -PassThru -Wait
        if ($process.ExitCode -ne 0 -or (Test-Path -LiteralPath $uninstallKey)) {
            throw "Uninstall verification failed. See $uninstallLog"
        }
        Write-Output 'Uninstall passed; temporary Beaver3D registration removed.'
    }
}
