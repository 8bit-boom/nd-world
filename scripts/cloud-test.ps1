<#
.SYNOPSIS
  Runs the full "tests" workflow on GitHub for a branch and watches it. Nothing is compiled on this PC.

.EXAMPLE
  .\scripts\cloud-test.ps1
  .\scripts\cloud-test.ps1 -Ref my-branch
#>
param([string]$Ref)

$ErrorActionPreference = "Stop"

function Stop-With($message) {
    Write-Host $message -ForegroundColor Red
    exit 1
}

if (-not (Get-Command gh -ErrorAction SilentlyContinue)) {
    Stop-With "The GitHub CLI (gh) is not installed: https://cli.github.com/ (winget install GitHub.cli)"
}
gh auth status *> $null
if ($LASTEXITCODE -ne 0) { Stop-With "gh is not signed in. Run: gh auth login" }

if (-not $Ref) {
    $Ref = "$(git branch --show-current)".Trim()
    if (-not $Ref) { Stop-With "No branch is checked out. Give one: .\scripts\cloud-test.ps1 -Ref <branch or tag>" }
}

# what GitHub has for that ref is what gets tested
$sha = "$(gh api "repos/{owner}/{repo}/commits/$Ref" --jq .sha)".Trim()
if ($LASTEXITCODE -ne 0 -or -not $sha) { Stop-With "GitHub has no '$Ref'. Push it first: git push -u origin $Ref" }
$local = "$(git rev-parse HEAD)".Trim()
if ($local -ne $sha) {
    Write-Host "Note: GitHub's $Ref is $($sha.Substring(0, 8)), your checkout is $($local.Substring(0, 8)). Only what is pushed is tested." -ForegroundColor Yellow
} elseif (git status --porcelain) {
    Write-Host "Note: uncommitted changes are not tested." -ForegroundColor Yellow
}

function Get-Runs {
    $json = gh run list --workflow tests.yml --event workflow_dispatch --commit $sha --limit 20 --json databaseId,url
    if ($LASTEXITCODE -ne 0) { Stop-With "Could not list the workflow runs." }
    # ConvertFrom-Json hands an empty list on as one empty item in Windows PowerShell
    @("$json" | ConvertFrom-Json) | Where-Object { $_ -and $_.databaseId }
}

$before = @(Get-Runs | ForEach-Object { $_.databaseId })
gh workflow run tests.yml --ref $Ref
if ($LASTEXITCODE -ne 0) { Stop-With "Could not start the workflow." }

$run = $null
for ($i = 0; $i -lt 30 -and -not $run; $i++) {
    Start-Sleep -Seconds 2
    $run = Get-Runs | Where-Object { $before -notcontains $_.databaseId } | Select-Object -First 1
}
if (-not $run) { Stop-With "The run was started but did not appear. Look under the repository's Actions tab." }

Write-Host "Testing $Ref ($($sha.Substring(0, 8))): $($run.url)"
gh run watch $run.databaseId --exit-status
$result = $LASTEXITCODE
if ($result -eq 0) {
    Write-Host "PASSED: $($run.url)" -ForegroundColor Green
} else {
    Write-Host "FAILED or cancelled: $($run.url)" -ForegroundColor Red
    Write-Host "The failing log: gh run view $($run.databaseId) --log-failed"
}
exit $result
