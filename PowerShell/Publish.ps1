<#
.SYNOPSIS
Prepares a commit of Web UI: updates its Rust dependencies, formats, builds and tests it, increments the versions of
what it changes, and installs its tools from this copy.

.DESCRIPTION
Select this script in Task Proxy's Git Controller (Run Before Commit) to run it before every commit. If any step fails,
the commit is cancelled. Committing, pushing and publishing on crates.io are left to Task Proxy and the Publish page.
(It replaced webuisave, the console app that did all of it, retired 2026-12-02.)

Only changes to its code count: files in .taskproxy/, PowerShell/, .github/ and .claude/, and Markdown files, change no
version. webui_procs has its own version, incremented only when files in webui_procs/ change, so it's published only
then; any other change increments the version webui and webapp_post_build share. IncrementVersion.ps1
increments them.

.PARAMETER Version
Which part of the changed versions to increment (patch, minor or major). A minor or major webui_procs change gives
webui a patch increment too.

.PARAMETER All
Run every step whatever changed, incrementing both versions.

.PARAMETER DryRun
Only report the changed files and the steps that would run. Changes nothing.

.PARAMETER SkipCargoUpdate
Do not run cargo update, so Cargo.lock keeps the dependency versions it has.

.PARAMETER SkipFormat
Do not format the code with cargo fmt.

.PARAMETER SkipTests
Do not build and run the tests.

.PARAMETER SkipIncrementVersion
Leave the version as it is.

.PARAMETER SkipInstall
Do not install webui and webapp_post_build from this copy, which the websites on this machine run.
#>
[CmdletBinding()]
param(
    [ValidateSet('patch', 'minor', 'major')]
    [string]$Version = 'patch',
    [switch]$All,
    [switch]$DryRun,
    [switch]$SkipCargoUpdate,
    [switch]$SkipFormat,
    [switch]$SkipTests,
    [switch]$SkipIncrementVersion,
    [switch]$SkipInstall
)
$ErrorActionPreference = 'Stop'

# A Publish that fails leaves everything it printed in .logs (which git ignores), so the failure can be read after the
# terminal is gone. Each Publish starts by clearing the logs before it, and one that passes leaves none.
$publishLogs = Join-Path (Split-Path $PSScriptRoot -Parent) '.logs'
if (Test-Path -LiteralPath $publishLogs) { Get-ChildItem -LiteralPath $publishLogs -Force | Remove-Item -Recurse -Force }
$null = New-Item -ItemType Directory -Force -Path $publishLogs
$publishLog = Join-Path $publishLogs ('publish-{0:yyyy-MM-dd-HHmmss}.log' -f (Get-Date))
$null = Start-Transcript -LiteralPath $publishLog -UseMinimalHeader
# While the log is kept, PowerShell takes what programs print to stderr (cargo's progress, git's notes) for errors
# and shows it red. Show it plain; a real failure stops at the trap, which shows red again.
$publishErrorStyle = $PSStyle.Formatting.Error
$PSStyle.Formatting.Error = ''
trap {
    $PSStyle.Formatting.Error = $publishErrorStyle
    $null = Stop-Transcript
    Add-Content -LiteralPath $publishLog -Value ($_ | Out-String)
    Write-Host "Publish failed. What it printed is in $publishLog" -ForegroundColor Red
    break
}
function Complete-PublishLog {
    $PSStyle.Formatting.Error = $publishErrorStyle
    $null = Stop-Transcript
    Remove-Item -LiteralPath $publishLog -Force -ErrorAction SilentlyContinue
}

# Some steps clear the screen when they start (IncrementVersion.ps1 does), which would hide what the earlier steps did.
function Clear-Host { }

$root = Split-Path $PSScriptRoot -Parent

# Cargo where rustup puts it, when it isn't on this script's PATH
$cargoBin = Join-Path $HOME '.cargo/bin'
if (-not (Get-Command cargo -CommandType Application -ErrorAction SilentlyContinue) -and (Test-Path $cargoBin)) { $env:PATH = "$cargoBin$([IO.Path]::PathSeparator)$env:PATH" }

function Invoke-Check([string]$Name, [scriptblock]$Command) {
    Write-Host "== $Name" -ForegroundColor Cyan
    if ($DryRun) { return }
    # (Back with Set-Location -LiteralPath: Pop-Location reads [ ] in a folder's name as a wildcard, 2026-12-10)
    $startedIn = (Get-Location).ProviderPath
    Set-Location -LiteralPath $root
    try {
        $global:LASTEXITCODE = 0
        # (Its errors are read with its output, as text: a program's stderr run in a script block was written to the
        # log twice, 2026-12-08)
        & ([scriptblock]::Create("$Command 2>&1")) | ForEach-Object { "$_" } | Out-Host
        if ($LASTEXITCODE) { throw "$Name failed with exit code $LASTEXITCODE." }
    }
    finally {
        Set-Location -LiteralPath $startedIn
    }
}

# The files this commit changes, as git reports them (read only: --no-optional-locks keeps git status from refreshing
# the index), leaving out what changes no version.
function Get-CodeChanges {
    $global:LASTEXITCODE = 0
    $raw = git -C $root --no-optional-locks status --porcelain=v1 -z --untracked-files=all
    if ($LASTEXITCODE) { throw "git status failed with exit code $LASTEXITCODE." }
    $fields = ($raw -join "`0").Split([char]0, [StringSplitOptions]::RemoveEmptyEntries)
    $files = @()
    for ($i = 0; $i -lt $fields.Count; $i++) {
        $status = $fields[$i].Substring(0, 2)
        $path = $fields[$i].Substring(3)
        # (A rename or copy is followed by the path it came from)
        if ($status -match '[RC]') { $i++ }
        $files += $path
    }
    return @($files | Where-Object { $_ -notmatch '^(\.taskproxy|PowerShell|\.github|\.claude)/' -and $_ -notmatch '\.md$' })
}

$changes = @(Get-CodeChanges)
$changes | ForEach-Object { Write-Host "  $_" -ForegroundColor DarkGray }
if (-not $All -and -not $changes.Count) {
    Write-Host 'No code changed, so no version change.' -ForegroundColor Yellow
    Complete-PublishLog
    Write-Host 'Ready to commit.' -ForegroundColor Green
    return
}
Get-Command cargo -CommandType Application -ErrorAction Stop | Out-Null
# First, so the build and tests use the updated dependencies (security fixes such as the ones Dependabot reports).
if (-not $SkipCargoUpdate) { Invoke-Check "Update Web UI's Rust dependencies" { cargo update } }
if (-not $SkipFormat) { Invoke-Check 'Format the code' { cargo fmt --all } }
if (-not $SkipTests) {
    # What the deploy workflow runs on every push to main
    Invoke-Check 'Build Web UI' { cargo build }
    Invoke-Check "Run Web UI's tests" { cargo test }
}
# Once everything has passed, so a Publish that fails leaves the version alone.
if (-not $SkipIncrementVersion) {
    # webui_procs's files are its own; everything else is webui's
    $crates = if ($All) { @('webui', 'webui_procs') } else { @($changes | ForEach-Object { if ($_ -like 'webui_procs/*') { 'webui_procs' } else { 'webui' } } | Select-Object -Unique) }
    Write-Host "== Increment the $Version version of $($crates -join ' and ')" -ForegroundColor Cyan
    if (-not $DryRun) {
        $arguments = @{ Crates = $crates }
        if ($Version -eq 'major') { $arguments.major = $true }
        if ($Version -eq 'minor') { $arguments.minor = $true }
        $global:LASTEXITCODE = 0
        $startedIn = (Get-Location).ProviderPath
        Set-Location -LiteralPath $root
        try { & (Join-Path $PSScriptRoot 'IncrementVersion.ps1') @arguments }
        finally { Set-Location -LiteralPath $startedIn }
        if ($LASTEXITCODE) { throw "Incrementing the version failed with exit code $LASTEXITCODE." }
    }
    # (Cargo.lock names the crates' own versions too: only this updates them, without touching dependencies)
    Invoke-Check 'Update the versions in Cargo.lock' { cargo update --workspace --offline }
}
# Last, so the tools the websites on this machine run (webui serves them, webapp_post_build prerenders them) are this
# version.
if (-not $SkipInstall) {
    Invoke-Check 'Install webui from this copy' { cargo install --path webui --features all --locked }
    Invoke-Check 'Install webapp_post_build from this copy' { cargo install --path webapp_post_build --locked }
}
Complete-PublishLog
Write-Host 'Ready to commit.' -ForegroundColor Green
