param(
  [string]$Version = $env:VERSION,
  [string]$Target = $env:TARGET,
  [string]$Makensis = $env:MAKENSIS,
  [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')

if (-not $Version) {
  $match = Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
  if (-not $match) {
    throw 'Could not determine the version from Cargo.toml.'
  }
  $Version = $match.Matches[0].Groups[1].Value
}

if ($Target -and $Target -notmatch '^(x86_64|aarch64)-') {
  throw "Unsupported target: $Target"
}

$numericParts = (($Version -split '-')[0] -split '\.')
while ($numericParts.Count -lt 4) {
  $numericParts += '0'
}
$versionNumeric = ($numericParts | Select-Object -First 4) -join '.'

$env:RCHAMBER_VERSION = $Version
$dist = Join-Path (Get-Location) 'dist'
New-Item -ItemType Directory -Force -Path $dist | Out-Null

if (-not $SkipBuild) {
  $buildArgs = @('build', '--release', '-p', 'rchamber')
  if ($Target) {
    $buildArgs += @('--target', $Target)
  }
  & cargo @buildArgs
  if ($LASTEXITCODE -ne 0) {
    throw 'cargo build failed.'
  }
}

$sourcePath = if ($Target) {
  "target\$Target\release"
} else {
  'target\release'
}
$bin = Join-Path (Get-Location) "$sourcePath\rchamber.exe"
if (-not (Test-Path $bin)) {
  throw "The release build is missing: $bin"
}
$sourceRel = "..\..\$sourcePath"

$zipName = "RustChamber-$Version-windows-x86_64"
$stage = Join-Path $dist $zipName
$zip = Join-Path $dist "$zipName.zip"
if (Test-Path $stage) {
  Remove-Item -Recurse -Force $stage
}
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item $bin (Join-Path $stage 'rchamber.exe')
Copy-Item README.md, LICENSE, NOTICE $stage
Remove-Item $zip -ErrorAction SilentlyContinue
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -CompressionLevel Optimal
Write-Output $zip

function Find-Makensis {
  if ($Makensis) {
    if (Test-Path $Makensis) {
      return $Makensis
    }
    throw "MAKENSIS points to a file that does not exist: $Makensis"
  }
  foreach ($name in 'makensis.exe', 'makensis') {
    $command = Get-Command $name -ErrorAction SilentlyContinue
    if ($command) {
      return $command.Source
    }
  }
  $candidates = @()
  if ($env:NSISDIR) {
    $candidates += (Join-Path $env:NSISDIR 'makensis.exe')
  }
  foreach ($root in @($env:ProgramFiles, ${env:ProgramFiles(x86)})) {
    if ($root) {
      $candidates += (Join-Path $root 'NSIS\makensis.exe')
    }
  }
  foreach ($candidate in $candidates) {
    if (Test-Path $candidate) {
      return $candidate
    }
  }
  throw 'NSIS was not found. Install it or set MAKENSIS to the makensis.exe path.'
}

$makensis = Find-Makensis
$nsi = Join-Path (Get-Location) 'packaging\windows\rchamber.nsi'
& $makensis '/V2' "/DVERSION=$Version" "/DVERSION_NUMERIC=$versionNumeric" "/DSOURCE_DIR=$sourceRel" $nsi
if ($LASTEXITCODE -ne 0) {
  throw 'NSIS failed.'
}

$exe = Join-Path $dist "RustChamber-$Version-windows-x64.exe"
if (-not (Test-Path $exe)) {
  throw "The installer was not created: $exe"
}
Write-Output $exe

$checksums = Join-Path $dist "RustChamber-$Version-windows-x64.sha256"
$lines = foreach ($file in @($exe, $zip)) {
  $name = Split-Path $file -Leaf
  $hash = (Get-FileHash -Algorithm SHA256 $file).Hash.ToLowerInvariant()
  "$hash  $name"
}
Set-Content -Path $checksums -Value $lines -Encoding ascii
Write-Output $checksums
