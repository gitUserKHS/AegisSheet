param(
    [string]$BuildType = "Release",
    [switch]$RunTests
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$buildDir = Join-Path $repoRoot "build"

# Find Visual Studio (any edition, 2019 or later, with the x64 C++ tools) through vswhere, which
# every Visual Studio installer ships. AEGIS_VS_ROOT overrides the search.
$vsRoot = $env:AEGIS_VS_ROOT
$vsMajor = 0
if (-not $vsRoot) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vswhere) {
        $found = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -format json | ConvertFrom-Json
        if ($found) {
            $first = @($found)[0]
            $vsRoot = $first.installationPath
            $vsMajor = [int]($first.installationVersion.Split('.')[0])
        }
    }
}
if (-not $vsRoot) {
    throw "Visual Studio with the 'Desktop development with C++' workload was not found (set AEGIS_VS_ROOT to its folder)"
}
$vcvars = "$vsRoot\VC\Auxiliary\Build\vcvars64.bat"
$vsCmake = "$vsRoot\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe"
$vsNinja = "$vsRoot\Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja\ninja.exe"
$cmakeExe = if (Test-Path $vsCmake) { $vsCmake } else { "cmake" }
$vsGenerator = switch ($vsMajor) {
    16 { "Visual Studio 16 2019" }
    17 { "Visual Studio 17 2022" }
    18 { "Visual Studio 18 2026" }
    default { "" }
}

if (-not (Test-Path $vcvars)) {
    throw "vcvars64.bat not found at $vcvars"
}
Write-Host "[AegisSheet] Using Visual Studio at $vsRoot"

$env:VSCMD_SKIP_SENDTELEMETRY = "1"

Write-Host "[AegisSheet] Configuring ($BuildType) with MSVC x64 + Ninja..."
$makeArg = if (Test-Path $vsNinja) { "-DCMAKE_MAKE_PROGRAM=`"$vsNinja`"" } else { "" }
$cmdConfigure = "chcp 65001 >nul && call `"$vcvars`" >nul && `"$cmakeExe`" -S `"$repoRoot`" -B `"$buildDir`" -G Ninja $makeArg -DCMAKE_BUILD_TYPE=$BuildType -DCMAKE_CXX_COMPILER=cl"
cmd /c $cmdConfigure
if ($LASTEXITCODE -ne 0) {
    Write-Warning "Ninja configuration failed; using the Visual Studio generator..."
    $buildDir = Join-Path $buildDir "visual-studio"
    $genArg = if ($vsGenerator) { "-G `"$vsGenerator`"" } else { "" }
    $cmdFallback = "chcp 65001 >nul && call `"$vcvars`" >nul && `"$cmakeExe`" -S `"$repoRoot`" -B `"$buildDir`" $genArg -A x64"
    cmd /c $cmdFallback
    if ($LASTEXITCODE -ne 0) {
        throw "CMake configure failed with code $LASTEXITCODE"
    }
}

Write-Host "[AegisSheet] Building all targets..."
$cmdBuild = "chcp 65001 >nul && call `"$vcvars`" >nul && `"$cmakeExe`" --build `"$buildDir`" --config $BuildType --parallel"
cmd /c $cmdBuild
if ($LASTEXITCODE -ne 0) {
    throw "Build or deployment failed with code $LASTEXITCODE. See the output above."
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
