# Starts Starling Voz. The first start prepares the game's files from your own Minecraft: Java Edition 26.3.
# MINECRAFT_DIR names its folder when it is in none of the usual places.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$version = '26.3'

function Prepare {
    $found = $false
    foreach ($dir in @($env:MINECRAFT_DIR, "$env:APPDATA\.minecraft")) {
        if (-not $dir -or -not (Test-Path "$dir\versions\$version\$version.json")) { continue }
        $jar = Join-Path $PSScriptRoot "server-$version.jar"
        if (-not (Test-Path $jar)) {
            $json = Get-Content -Raw "$dir\versions\$version\$version.json" | ConvertFrom-Json
            Write-Host "Downloading Minecraft's server.jar from Mojang..."
            Invoke-WebRequest -UseBasicParsing $json.downloads.server.url -OutFile $jar
        }
        # A launcher may have rewritten its copy, which is then refused: the next one is tried.
        & .\sunrise-prepare.exe --prepare --complete --minecraft-dir $dir --server-jar $jar
        if ($LASTEXITCODE -eq 0) { return }
        $found = $true
    }
    if (Test-Path "$env:APPDATA\PrismLauncher\libraries\com\mojang\minecraft\$version") {
        & .\sunrise-prepare.exe --prepare --complete --prism-dir "$env:APPDATA\PrismLauncher"
        return
    }
    if ($found) { exit 1 }
    Write-Host "Minecraft: Java Edition $version was not found. Play it once in the official launcher, or set MINECRAFT_DIR."
    exit 1
}

& .\sunrise-prepare.exe --check *> $null
if ($LASTEXITCODE -ne 0) {
    Prepare
    if ($LASTEXITCODE -ne 0) { exit 1 }
}
New-Item -ItemType Directory -Force game | Out-Null
& .\starling-voz.exe --game-dir "$PSScriptRoot\game" --home "$PSScriptRoot\game" @args
exit $LASTEXITCODE
