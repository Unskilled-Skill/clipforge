# Native capture checks; isolated from the running app and its clips.
$ErrorActionPreference='Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)
if (-not (Test-Path -LiteralPath 'src-tauri/target/debug/obs.dll')) { throw 'OBS runtime is missing beside the debug build. Run the desktop development app once to download it.' }
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib capture_regression::tests::capture_matrix -- --ignored --exact --nocapture --test-threads=1
if ($LASTEXITCODE -ne 0) { throw 'Capture regression matrix failed. See the output above.' }
