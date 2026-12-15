# Run after wasm-bindgen has written pkg/pdf_filter_next_wasm.js and
# pkg/pdf_filter_next_wasm_bg.wasm. Renames both with a content hash and
# updates the imports so browsers never keep an old immutable-cached build.
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    $h = (Get-FileHash 'pkg\pdf_filter_next_wasm_bg.wasm' -Algorithm SHA256).Hash.Substring(0, 10).ToLower()
    $wasmName = "pdf_filter_next_wasm_bg.$h.wasm"
    $jsName = "pdf_filter_next_wasm.$h.js"
    $js = Get-Content 'pkg\pdf_filter_next_wasm.js' -Raw
    $js = $js -replace 'pdf_filter_next_wasm_bg(?:[.][0-9a-f]+)?\.wasm', $wasmName
    Set-Content 'pkg\pdf_filter_next_wasm.js' -Value $js -Encoding utf8 -NoNewline
    Remove-Item 'pkg\pdf_filter_next_wasm_bg.*.wasm' -ErrorAction SilentlyContinue
    Remove-Item 'pkg\pdf_filter_next_wasm.*.js' -ErrorAction SilentlyContinue
    Move-Item 'pkg\pdf_filter_next_wasm_bg.wasm' "pkg\$wasmName" -Force
    Move-Item 'pkg\pdf_filter_next_wasm.js' "pkg\$jsName" -Force
    $app = Get-Content 'app.js' -Raw
    $app = $app -replace '\./pkg/pdf_filter_next_wasm(?:\.[0-9a-f]+)?\.js', "./pkg/$jsName"
    Set-Content 'app.js' -Value $app -Encoding utf8 -NoNewline
    Write-Host "Packaged $wasmName / $jsName"
}
finally {
    Pop-Location
}
