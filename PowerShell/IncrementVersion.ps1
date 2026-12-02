<#
.SYNOPSIS
Increments the versions of Web UI's crates (the patch by default).

.DESCRIPTION
Two versions, incremented apart:

- webui: the version webui and webapp_post_build share (each line marked #syncwebui), with webui's VERSION
  constant and the READMEs.
- webui_procs: its own, in webui_procs/Cargo.toml, and the version webui depends on it at.

Publish.ps1 names the ones whose files a commit changes. In versions before 1.0 a minor version is a breaking change, so
with -minor or -major, webui_procs also gives webui a patch increment, which publishes webui asking for the new
webui_procs. A webui_procs patch leaves webui alone: the version webui asks for already takes any newer patch.

The Web UI website has its own version, in the WebUIWeb repo.

.PARAMETER Crates
Which to increment: webui, webui_procs, or both. webui when none is named.

.PARAMETER major
Increment the major version and reset the minor and patch to 0.

.PARAMETER minor
Increment the minor version and reset the patch to 0.
#>
Param (
    [ValidateSet('webui', 'webui_procs')]
    [string[]]$Crates = @('webui'),
    [Switch]$major,
    [Switch]$minor
)
$ErrorActionPreference = 'Stop'

# Paths below are relative to the repo root, wherever this is run from.
Set-Location (Split-Path $PSScriptRoot -Parent)

$asked = if ($major) { 'major' } elseif ($minor) { 'minor' } else { 'patch' }
$bumps = [ordered]@{}
if ($Crates -contains 'webui_procs') { $bumps.webui_procs = $asked }
if ($Crates -contains 'webui') { $bumps.webui = $asked }
elseif ($asked -ne 'patch' -and $bumps.Contains('webui_procs')) { $bumps.webui = 'patch' }

$rgxVersion = '(?m)^version = "([0-9]+)\.([0-9]+)\.([0-9]+)"'
function Step-Version([string]$Path, [string]$Bump) {
    $found = [regex]::Match((Get-Content -Path $Path -Raw), $rgxVersion)
    if (-not $found.Success) { throw "No version was found in $Path." }
    $vmajor = [int]$found.Groups[1].Value
    $vminor = [int]$found.Groups[2].Value
    $vpatch = [int]$found.Groups[3].Value
    switch ($Bump) {
        'major' { $vmajor++; $vminor = 0; $vpatch = 0 }
        'minor' { $vminor++; $vpatch = 0 }
        default { $vpatch++ }
    }
    return "$vmajor.$vminor.$vpatch"
}

function UpdateProjectVersion {
    Param (
        [string] $projectPath,
        [string] $rgxTargetXML,
        [string] $newXML
    )

    if (!(Test-Path -Path $projectPath)) {
        Write-Host "Not found - $projectPath" -BackgroundColor Red -ForegroundColor White
        return;
    }
    $content = Get-Content -Path $projectPath -Encoding UTF8 -Raw

    $content -match $rgxTargetXML | ForEach-Object {
        if ($_ -eq $False) { return; }
        $old = $Matches[0];
        Write-Host "Matches '$old'";
        if ($old -eq $newXML) {
            Write-Host "Already up to date - $projectPath - $old === $newXML" -ForegroundColor Cyan
            return;
        }
        $newContent = ($content).replace($old, $newXML).Trim()
        $newContent | Set-Content -Path $projectPath -Encoding UTF8
        Write-Host "Updated - $projectPath" -ForegroundColor Green
    }
}

function ApplyVersionUpdates {
    Param (
        [string] $path,
        [string] $filter,
        [string] $rgxTargetXML,
        [string] $newXML
    )
    Get-ChildItem -Path $path -Filter $filter -Recurse -File -Force | ForEach-Object {
        UpdateProjectVersion $_.FullName $rgxTargetXML $newXML
    }
}

# Both worked out before either is written, so a problem changes nothing
$procsVersion = if ($bumps.Contains('webui_procs')) { Step-Version ./webui_procs/Cargo.toml $bumps.webui_procs }
$version = if ($bumps.Contains('webui')) { Step-Version ./webui/Cargo.toml $bumps.webui }

if ($procsVersion) {
    Write-Host "webui_procs: $procsVersion" -ForegroundColor Green
    UpdateProjectVersion ./webui_procs/Cargo.toml '(?m)^version = "([0-9\.]+)"' "version = ""$procsVersion"""
    # The version webui depends on it at, so webui published from now on asks for at least this one
    UpdateProjectVersion ./webui/Cargo.toml 'webui_procs = \{ path = "../webui_procs", version = "([0-9\.]+)" \}' "webui_procs = { path = ""../webui_procs"", version = ""$procsVersion"" }"
}

if ($version) {
    Write-Host "webui: $version" -ForegroundColor Green
    ApplyVersionUpdates ./webui/src lib.rs 'pub const VERSION: &str = "([0-9\.]+)";' "pub const VERSION: &str = ""$version"";"
    ApplyVersionUpdates ./webui Cargo.toml 'version = "([0-9\.]+)"[ ]*#syncwebui' "version = ""$version"" #syncwebui"
    ApplyVersionUpdates ./webapp_post_build Cargo.toml 'version = "([0-9\.]+)"[ ]*#syncwebui' "version = ""$version"" #syncwebui"
    # Only the READMEs that hold the version, so the search skips target/ and node_modules/. webui_procs's README
    # shows how to depend on webui, so it names webui's version.
    foreach ($readme in @('./README.md', './webui/README.md', './webui_procs/README.md')) {
        UpdateProjectVersion $readme '\[WebUI Version\: ([0-9\.]+)\]' "[WebUI Version: $version]"
    }
    ApplyVersionUpdates ./webui README.md 'webui = "([0-9\.]+)"' "webui = ""$version"""
    ApplyVersionUpdates ./webui README.md 'webui = { version = "([0-9\.]+)"' "webui = { version = ""$version"""
    ApplyVersionUpdates ./webui_procs README.md 'webui = "([0-9\.]+)"' "webui = ""$version"""
    ApplyVersionUpdates ./webui_procs README.md 'webui = { version = "([0-9\.]+)"' "webui = { version = ""$version"""
}
