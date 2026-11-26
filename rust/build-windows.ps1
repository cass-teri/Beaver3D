param(
    [string]$InnoCompiler = $env:BEAVER_INNO_COMPILER,
    [switch]$SkipBuild
)
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    if (-not $InnoCompiler) {
        $candidates = @(
            (Join-Path $PSScriptRoot '.runtime/inno/ISCC.exe'),
            "${env:ProgramFiles}/Inno Setup 7/ISCC.exe",
            "${env:ProgramFiles(x86)}/Inno Setup 6/ISCC.exe"
        )
        $InnoCompiler = $candidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    }
    if (-not $InnoCompiler -or -not (Test-Path -LiteralPath $InnoCompiler)) {
        throw 'Install Inno Setup 7 or pass -InnoCompiler with the path to ISCC.exe.'
    }
    $vswhere = "${env:ProgramFiles(x86)}/Microsoft Visual Studio/Installer/vswhere.exe"
    $visualStudio = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($LASTEXITCODE -ne 0 -or -not $visualStudio) { throw 'Visual Studio C++ Build Tools are required.' }
    $redistVersion = (Get-Content -LiteralPath (Join-Path $visualStudio 'VC/Auxiliary/Build/Microsoft.VCRedistVersion.default.txt')).Trim()
    $redist = Join-Path $visualStudio "VC/Redist/MSVC/$redistVersion/x64/Microsoft.VC143.CRT"
    if (-not $SkipBuild) {
        python tools/setup_ffmpeg_runtime.py
        if ($LASTEXITCODE -ne 0) { throw 'FFmpeg setup failed.' }
        python tools/setup_dxc_runtime.py
        if ($LASTEXITCODE -ne 0) { throw 'DXC setup failed.' }
        python tools/setup_usd_runtime.py
        if ($LASTEXITCODE -ne 0) { throw 'OpenUSD setup failed.' }
        cargo build --release --locked --target x86_64-pc-windows-msvc
        if ($LASTEXITCODE -ne 0) { throw 'Windows release build failed.' }
    }
    python tools/package_windows.py --compiler $InnoCompiler --vc-runtime $redist --vs-notices (Join-Path $visualStudio 'Licenses/1033/Redist.txt')
    if ($LASTEXITCODE -ne 0) { throw 'Windows packaging failed.' }
} finally {
    Pop-Location
}
