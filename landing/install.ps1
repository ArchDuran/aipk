# AIPK install script for Windows — https://aipk.dev/install.ps1
#   irm https://aipk.dev/install.ps1 | iex
# Downloads the release archive, checks it against SHA256SUMS, installs aipk.exe to
# %LOCALAPPDATA%\aipk\bin and adds it to the user PATH.
# Environment: AIPK_VERSION (default: latest), AIPK_INSTALL_DIR, AIPK_RELEASE_URL.
$ErrorActionPreference = 'Stop'
$Repo = 'ArchDuran/aipk'
$Base = if ($env:AIPK_RELEASE_URL) { $env:AIPK_RELEASE_URL } else { "https://github.com/$Repo/releases/download" }
$Dir = if ($env:AIPK_INSTALL_DIR) { $env:AIPK_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'aipk\bin' }
if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') { throw "aipk: only x86_64 Windows builds are published" }
$Version = $env:AIPK_VERSION
if (-not $Version) {
  $Version = (Invoke-RestMethod "https://api.github.com/repos/$Repo/releases/latest").tag_name
}
$Version = $Version.TrimStart('v')
$Url = "$Base/v$Version"
$Asset = 'aipk-windows-x86_64.zip'
$Tmp = Join-Path ([IO.Path]::GetTempPath()) ("aipk-" + [guid]::NewGuid())
New-Item -ItemType Directory $Tmp | Out-Null
try {
  Write-Host "Downloading aipk $Version..."
  Invoke-WebRequest -UseBasicParsing "$Url/$Asset" -OutFile (Join-Path $Tmp $Asset)
  Invoke-WebRequest -UseBasicParsing "$Url/SHA256SUMS" -OutFile (Join-Path $Tmp 'SHA256SUMS')
  $Line = Get-Content (Join-Path $Tmp 'SHA256SUMS') | Where-Object { $_ -match "\s\*?$([regex]::Escape($Asset))$" } | Select-Object -First 1
  if (-not $Line) { throw "aipk: $Asset is not listed in SHA256SUMS" }
  $Want = ($Line -split '\s+')[0].ToLower()
  $Got = (Get-FileHash -Algorithm SHA256 (Join-Path $Tmp $Asset)).Hash.ToLower()
  if ($Got -ne $Want) { throw "aipk: checksum mismatch for $Asset - not installing" }
  Expand-Archive -Force (Join-Path $Tmp $Asset) $Tmp
  New-Item -ItemType Directory -Force $Dir | Out-Null
  Move-Item -Force (Join-Path $Tmp 'aipk.exe') (Join-Path $Dir 'aipk.exe')
} finally {
  Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
}
$UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (($UserPath -split ';') -notcontains $Dir) {
  [Environment]::SetEnvironmentVariable('Path', "$UserPath;$Dir", 'User')
  Write-Host "Added $Dir to your PATH (open a new terminal)."
}
Write-Host "Installed aipk $Version to $Dir\aipk.exe"
