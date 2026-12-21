# Use Cargo's artifact list so test binaries, debug symbols and stale files cannot
# be mistaken for application executables. Run from the workspace root.
$ErrorActionPreference = 'Stop'
$artifacts = cargo build --locked --workspace --release --message-format=json-render-diagnostics
if ($LASTEXITCODE -ne 0) {
    throw 'Release build failed.'
}

$binaries = @($artifacts | ConvertFrom-Json | Where-Object {
    $_.reason -eq 'compiler-artifact' -and $_.target.kind -contains 'bin'
})
if ($binaries.Count -ne 1 -or $binaries[0].target.name -ne 'cleansync') {
    throw "Expected one cleansync executable. Found $($binaries.Count) binary targets."
}

$executable = $binaries[0].executable
$version = & $executable --version
if ($LASTEXITCODE -ne 0 -or $version -notmatch '^CleanSync \d+\.\d+\.\d+') {
    throw "Release smoke test failed for $executable"
}
Write-Output "Verified $version ($executable)"
