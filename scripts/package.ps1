# Build a portable bungeejump zip for Windows.
#
#   powershell -ExecutionPolicy Bypass -File scripts\package.ps1            # NVIDIA GPU build (large-v3-turbo + CUDA DLLs)
#   powershell -ExecutionPolicy Bypass -File scripts\package.ps1 -Cpu       # any PC (base.en on the CPU, small)
#   ... -NoModels    leave the speech models out (users put them in models\ themselves)
#   ... -NoZip       stage the folder only (dist\bungeejump-<version>-win64[-cpu]\)
#
# The zip never contains .env (API keys): the script refuses to finish if any staged file looks
# like it holds a key.

param([switch]$Cpu, [switch]$NoModels, [switch]$NoZip, [string]$Out = "dist")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$name = "bungeejump-$version-win64" + $(if ($Cpu) { "-cpu" } else { "" })
$stage = Join-Path $root (Join-Path $Out $name)

# 1. Build.
if ($Cpu) {
    cargo build --release --no-default-features -p bj-gui -p bj-cli --target-dir target\cpu
    if ($LASTEXITCODE) { throw "CPU build failed" }
    $bin = "target\cpu\release"
} else {
    cmd /c "`"$root\build.cmd`" -p bj-gui -p bj-cli"
    if ($LASTEXITCODE) { throw "GPU build failed" }
    $bin = "target\release"
}

# 2. Stage.
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force (Join-Path $stage "models") | Out-Null
Copy-Item "$bin\bungeejump.exe", "$bin\bj.exe", "README.md", "docs\TESTING.md" $stage
@"
# Copy this file to .env and fill in ONE provider. Keep .env private.
# Anthropic (default):
ANTHROPIC_API_KEY=
BJ_PLANNER_MODEL=claude-haiku-5-5
# Or a local model with Ollama (no key, nothing leaves the PC):
# BJ_PROVIDER=ollama
# BJ_PLANNER_MODEL=qwen3.8:27b
# Or any OpenAI-compatible service: openai, openrouter, gemini, deepseek, groq, lmstudio, vllm, custom
# BJ_PROVIDER=openrouter
# BJ_API_KEY=
# BJ_PLANNER_MODEL=
# BJ_BASE_URL=          (custom only)
"@ | Set-Content -Encoding utf8 (Join-Path $stage ".env.example")

if (-not $Cpu) {
    # whisper.cpp's CUDA build loads these at start-up (NVIDIA CUDA redistributables; nvcuda.dll comes with the driver).
    $cuda = if ($env:CUDA_PATH) { $env:CUDA_PATH } else { "C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.8" }
    foreach ($d in "cudart64_110.dll", "cublas64_11.dll", "cublasLt64_11.dll") {
        Copy-Item (Join-Path $cuda "bin\$d") $stage
    }
}

if (-not $NoModels) {
    $models = @(if ($Cpu) { "ggml-base.en.bin" } else { "ggml-large-v3-turbo-q5_0.bin" })
    $models += "ggml-silero-v5.1.2.bin"
    foreach ($m in $models) {
        $src = Join-Path "models" $m
        if (-not (Test-Path $src)) { throw "missing $src (download it first, see README)" }
        Copy-Item $src (Join-Path $stage "models")
    }
}

# 3. Secrets check: no .env, nothing that looks like an API key.
$bad = Get-ChildItem $stage -Recurse -File | Where-Object {
    $_.Name -eq ".env" -or ($_.Length -lt 5MB -and (Select-String -Path $_.FullName -Pattern 'sk-ant-[A-Za-z0-9_-]{20,}|sk-[A-Za-z0-9]{32,}' -Quiet))
}
if ($bad) { Remove-Item $stage -Recurse -Force; throw "refusing to package, possible secret in: $($bad.Name -join ', ')" }

# 4. Checksums and zip.
$sums = Get-ChildItem $stage -Recurse -File | Sort-Object FullName | ForEach-Object {
    "{0}  {1}" -f (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower(), $_.FullName.Substring($stage.Length + 1).Replace('\', '/')
}
$sums | Set-Content -Encoding ascii (Join-Path $stage "SHA256SUMS.txt")
$size = (Get-ChildItem $stage -Recurse -File | Measure-Object Length -Sum).Sum / 1MB
"Staged $stage ({0:N0} MB, {1} files)" -f $size, $sums.Count
if (-not $NoZip) {
    $zip = "$stage.zip"
    if (Test-Path $zip) { Remove-Item $zip -Force }
    Compress-Archive -Path "$stage\*" -DestinationPath $zip -CompressionLevel Optimal
    "{0}  {1}" -f (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower(), (Split-Path $zip -Leaf) | Set-Content -Encoding ascii "$zip.sha256"
    "Wrote $zip"
}
