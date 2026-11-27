param(
    [string]$BuildType = "Release",
    [switch]$RunTests
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$buildDir = Join-Path $repoRoot "build"
$vsRoot = "C:\Program Files\Microsoft Visual Studio\18\Community"
$vcvars = "$vsRoot\VC\Auxiliary\Build\vcvars64.bat"
$vsCmake = "$vsRoot\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe"
$vsNinja = "$vsRoot\Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja\ninja.exe"
$cmakeExe = if (Test-Path $vsCmake) { $vsCmake } else { "cmake" }

if (-not (Test-Path $vcvars)) {
    throw "vcvars64.bat not found at $vcvars"
}

$env:VSCMD_SKIP_SENDTELEMETRY = "1"

Write-Host "[AegisSheet] Configuring ($BuildType) with MSVC x64 + Ninja..."
$ninjaOk = $false
$makeArg = if (Test-Path $vsNinja) { "-DCMAKE_MAKE_PROGRAM=`"$vsNinja`"" } else { "" }
$cmdConfigure = "chcp 65001 >nul && call `"$vcvars`" >nul && `"$cmakeExe`" -S `"$repoRoot`" -B `"$buildDir`" -G Ninja $makeArg -DCMAKE_BUILD_TYPE=$BuildType -DCMAKE_CXX_COMPILER=cl"
cmd /c $cmdConfigure
if ($LASTEXITCODE -eq 0) {
    Write-Host "[AegisSheet] Building all targets with Ninja..."
    $cmdBuild = "chcp 65001 >nul && call `"$vcvars`" >nul && `"$cmakeExe`" --build `"$buildDir`" --parallel"
    cmd /c $cmdBuild
    if ($LASTEXITCODE -eq 0) {
        $ninjaOk = $true
    }
}

if (-not $ninjaOk) {
    Write-Warning "Ninja failed; falling back to Visual Studio 18 2026 generator..."
    if (Test-Path $buildDir) {
        Remove-Item -Recurse -Force $buildDir
    }
    $cmdFallback = "chcp 65001 >nul && call `"$vcvars`" >nul && `"$cmakeExe`" -S `"$repoRoot`" -B `"$buildDir`" -G `"Visual Studio 18 2026`" -A x64"
    cmd /c $cmdFallback
    if ($LASTEXITCODE -ne 0) {
        throw "CMake configure failed with code $LASTEXITCODE"
    }
    $cmdBuildVs = "chcp 65001 >nul && call `"$vcvars`" >nul && `"$cmakeExe`" --build `"$buildDir`" --config $BuildType --parallel"
    cmd /c $cmdBuildVs
    if ($LASTEXITCODE -ne 0) {
        throw "CMake build failed with code $LASTEXITCODE"
    }
}

if ($RunTests) {
    Write-Host "[AegisSheet] Running ctest..."
    $cmdTest = "chcp 65001 >nul && ctest --test-dir `"$buildDir`" -C $BuildType --output-on-failure"
    cmd /c $cmdTest
    if ($LASTEXITCODE -ne 0) {
        throw "Tests failed with code $LASTEXITCODE"
    }
}

Write-Host "[AegisSheet] Build complete."
