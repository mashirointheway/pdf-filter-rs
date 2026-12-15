# Serve the browser version at http://localhost:8788 (no install needed).
# Usage:  powershell -ExecutionPolicy Bypass -File serve.ps1
# Requires a local static server; Python is the simplest built-in option.
param([int]$Port = 8788)
$root = Join-Path $PSScriptRoot "web"
if (Get-Command python -ErrorAction SilentlyContinue) {
    Write-Host "Serving $root at http://localhost:$Port  (Ctrl+C to stop)"
    python -m http.server $Port --directory "$root" --bind 127.0.0.1
} elseif (Get-Command npx -ErrorAction SilentlyContinue) {
    Write-Host "Serving $root at http://localhost:$Port  (Ctrl+C to stop)"
    npx --yes serve "$root" -l "tcp://127.0.0.1:$Port"
} else {
    Write-Host "No static server found. Install Python or Node, or open web/index.html through any static host."
    exit 1
}
