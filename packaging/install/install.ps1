# Installs the `orbit` command, or updates it, for this Windows computer (in PowerShell):
#   irm https://github.com/Muhammad-Sharif-Ullah/orbit-mobile/releases/latest/download/install.ps1 | iex
# Already up to date: it says so and changes nothing. No administrator rights: it goes into
# %LOCALAPPDATA%\Programs\Orbit and onto the user's PATH.
#
# For trying it out: ORBIT_VERSION picks a version, ORBIT_DOWNLOAD the folder to download from,
# ORBIT_INSTALL_DIR where to install.
$ErrorActionPreference = 'Stop'
$repo = 'https://github.com/Muhammad-Sharif-Ullah/orbit-mobile'
function Fail($why) { Write-Host "orbit install: $why" -ForegroundColor Red; throw "orbit install: $why" }

# Arm computers run the x64 program too.
$system = 'windows-x64'
$version = $env:ORBIT_VERSION
if (-not $version) {
  try { $version = (Invoke-RestMethod -TimeoutSec 30 "https://api.github.com/repos/Muhammad-Sharif-Ullah/orbit-mobile/releases/latest").tag_name }
  catch { Fail 'cannot reach GitHub; check the internet connection and run this again' }
}
$version = $version.TrimStart('v')
if ($version -notmatch '^\d+\.\d+\.\d+') { Fail "no released version was found at $repo/releases" }

function Parse($v) { [version](($v -split '[-+]')[0]) }
$dir = $env:ORBIT_INSTALL_DIR
$current = Get-Command orbit -ErrorAction SilentlyContinue
if ($current) {
  $have = ((& $current.Source --version) -split ' ')[1]
  if ($have -and (Parse $have) -ge (Parse $version)) {
    Write-Host "orbit $have is installed and up to date ($($current.Source))."
    return
  }
  Write-Host "Updating orbit $have to $version ($($current.Source))"
  if (-not $dir) {
    $dir = Split-Path $current.Source
    try { [IO.File]::OpenWrite((Join-Path $dir '.orbit-write-test')).Close(); Remove-Item (Join-Path $dir '.orbit-write-test') }
    catch { Fail "$dir needs an administrator to change; update with the Orbit setup program from $repo/releases" }
  }
} else {
  Write-Host "Installing orbit $version for $system"
}
if (-not $dir) { $dir = Join-Path $env:LOCALAPPDATA 'Programs\Orbit' }

$name = "orbit-cli-$version-$system"
$from = if ($env:ORBIT_DOWNLOAD) { $env:ORBIT_DOWNLOAD } else { "$repo/releases/download/v$version" }
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("orbit-" + [guid]::NewGuid())
New-Item -ItemType Directory $tmp | Out-Null
try {
  try { Invoke-WebRequest -UseBasicParsing -TimeoutSec 300 "$from/$name.zip" -OutFile "$tmp\orbit.zip" }
  catch { Fail "the download of $name failed; check the internet connection, or look at $repo/releases" }
  Expand-Archive "$tmp\orbit.zip" $tmp
  $exe = Join-Path $tmp "$name\orbit.exe"
  if (-not (Test-Path $exe)) { Fail "the download has no orbit.exe; report it at $repo/issues" }
  New-Item -ItemType Directory -Force $dir | Out-Null
  # A running orbit.exe cannot be replaced, but it can be moved aside.
  $target = Join-Path $dir 'orbit.exe'
  if (Test-Path $target) { Move-Item -Force $target "$target.old" }
  Copy-Item $exe $target
  Remove-Item -Force "$target.old" -ErrorAction SilentlyContinue
} finally { Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue }

$path = [Environment]::GetEnvironmentVariable('Path', 'User')
if (-not (($path -split ';') -contains $dir)) {
  [Environment]::SetEnvironmentVariable('Path', ((@($path, $dir) | Where-Object { $_ }) -join ';'), 'User')
  Write-Host "Done: $(& $target --version), in $dir."
  Write-Host 'Open a new terminal window, then try: orbit doctor'
} else {
  Write-Host "Done: $(& $target --version). Try: orbit doctor"
}
