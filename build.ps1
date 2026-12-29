$ErrorActionPreference = "Stop"

$Target = "aarch64-unknown-linux-musl"
$BinName = "weather-led"
$DistDir = "dist"
$StageDir = Join-Path $DistDir "stage"
$ZipPath = Join-Path $DistDir "jarvis-plugin-arm64.zip"

cargo zigbuild --release --target $Target

$BinPath = Join-Path "target" (Join-Path $Target (Join-Path "release" $BinName))
if (-not (Test-Path $BinPath)) {
    throw "Binary not found: $BinPath"
}

# Проверка ELF-заголовка: 0x7F 'E' 'L' 'F', 64-bit (2), little-endian (1), e_machine = EM_AARCH64 (183 = 0xB7)
$bytes = [System.IO.File]::ReadAllBytes($BinPath)
if ($bytes.Length -lt 20) { throw "Binary too short" }
if ($bytes[0] -ne 0x7F -or $bytes[1] -ne 0x45 -or $bytes[2] -ne 0x4C -or $bytes[3] -ne 0x46) {
    throw "Not an ELF binary"
}
if ($bytes[4] -ne 2 -or $bytes[5] -ne 1) {
    throw "Unexpected ELF class/endianness"
}
$eMachine = [BitConverter]::ToUInt16($bytes, 18)
if ($eMachine -ne 183) {
    throw "Expected EM_AARCH64 (183), got $eMachine"
}
Write-Host "ELF verified: aarch64 (e_machine=$eMachine), size=$([math]::Round($bytes.Length / 1MB, 2)) MB"

if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

Copy-Item $BinPath (Join-Path $StageDir $BinName)
Copy-Item "plugin.json" (Join-Path $StageDir "plugin.json")

Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -Force
Write-Host "Archive ready: $ZipPath"