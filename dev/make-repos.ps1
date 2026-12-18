<#
.SYNOPSIS
    Creates repositories to try ThunderGit on: a merge stopped on conflicts, a history with
    branches, merges, tags and stashes, a parent with a submodule, and a large working tree.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File dev\make-repos.ps1
    powershell -ExecutionPolicy Bypass -File dev\make-repos.ps1 -Target C:\tmp\repos -Files 100000

    Everything goes under -Target (dev\repos by default, ignored by git). Running it again
    deletes and creates them again.
#>
param(
    [string]$Target = (Join-Path $PSScriptRoot 'repos'),
    [int]$Files = 20000
)

$ErrorActionPreference = 'Stop'

# The same identity and dates every time, so the repositories look the same on every machine.
$env:GIT_AUTHOR_NAME = 'Ana Ruiz'
$env:GIT_AUTHOR_EMAIL = 'ana@example.com'
$env:GIT_COMMITTER_NAME = 'Ana Ruiz'
$env:GIT_COMMITTER_EMAIL = 'ana@example.com'
$script:clock = 1735000000

function Invoke-Git {
    # Fails on a non-zero exit code, which PowerShell 5.1 would let through.
    & git @args
    if ($LASTEXITCODE -ne 0) { throw "git $args failed ($LASTEXITCODE)" }
}

function Save-Commit([string]$Message, [string]$Author) {
    $script:clock += 3600
    $env:GIT_AUTHOR_DATE = "@$($script:clock) +0100"
    $env:GIT_COMMITTER_DATE = "@$($script:clock) +0100"
    if ($Author) {
        $name, $mail = $Author -split '\|'
        $env:GIT_AUTHOR_NAME = $name
        $env:GIT_AUTHOR_EMAIL = $mail
    }
    Invoke-Git add -A
    Invoke-Git commit -q -m $Message
    $env:GIT_AUTHOR_NAME = 'Ana Ruiz'
    $env:GIT_AUTHOR_EMAIL = 'ana@example.com'
}

function Write-Lines([string]$Path, [string[]]$Lines) {
    $dir = Split-Path -Parent $Path
    if ($dir -and -not (Test-Path $dir)) { New-Item -ItemType Directory -Force $dir | Out-Null }
    [System.IO.File]::WriteAllText($Path, (($Lines -join "`n") + "`n"))
}

function New-Repo([string]$Name) {
    $path = Join-Path $Target $Name
    if (Test-Path $path) { Remove-Item -Recurse -Force $path }
    New-Item -ItemType Directory -Force $path | Out-Null
    Set-Location $path
    Invoke-Git init -q -b main
    Invoke-Git config core.autocrlf false
    return $path
}

New-Item -ItemType Directory -Force $Target | Out-Null
$start = Get-Location

try {
    # --- history: branches, merges, tags, a stash and changes of every kind -------------------
    $history = New-Repo 'history'
    Write-Lines "$history\README.md" @('# Shop', '', 'A small online shop.')
    Write-Lines "$history\src\cart.rs" @('pub struct Cart {', '    items: Vec<u32>,', '}')
    Save-Commit 'Initial commit'
    Invoke-Git tag v0.1.0
    Write-Lines "$history\src\cart.rs" @('pub struct Cart {', '    items: Vec<u32>,', '}', '', 'impl Cart {', '    pub fn total(&self) -> u32 {', '        self.items.iter().sum()', '    }', '}')
    Save-Commit 'Add the cart total'

    Invoke-Git checkout -q -b feature/login
    Write-Lines "$history\src\login.rs" @('pub fn login(user: &str) -> bool {', '    !user.is_empty()', '}')
    Save-Commit 'Login form' 'Marc Puig|marc@example.com'
    Write-Lines "$history\src\login.rs" @('/// Checks the user name.', 'pub fn login(user: &str) -> bool {', '    !user.trim().is_empty()', '}')
    Save-Commit 'Trim the user name before checking it' 'Marc Puig|marc@example.com'

    Invoke-Git checkout -q main
    Write-Lines "$history\README.md" @('# Shop', '', 'A small online shop.', '', '## Build', '', '    cargo build')
    Save-Commit 'Explain how to build'
    Invoke-Git merge -q --no-ff feature/login -m "Merge branch 'feature/login'"
    Invoke-Git tag -a v0.2.0 -m 'Login'

    Invoke-Git checkout -q -b feature/payments
    Write-Lines "$history\src\pay.rs" @('pub fn pay(amount: u32) -> Result<(), String> {', '    if amount == 0 { return Err("nothing to pay".into()); }', '    Ok(())', '}')
    Save-Commit 'Payments: first version' 'Laia Vidal|laia@example.com'
    Invoke-Git checkout -q -b spike/cache main
    Write-Lines "$history\src\cache.rs" @('// An experiment that may never be merged.')
    Save-Commit 'Spike: an in-memory cache'
    Invoke-Git checkout -q main
    Write-Lines "$history\src\cart.rs" @('pub struct Cart {', '    items: Vec<u32>,', '}', '', 'impl Cart {', '    /// Sum of the items, in cents.', '    pub fn total(&self) -> u32 {', '        self.items.iter().sum()', '    }', '}')
    Save-Commit 'Document the cart total'
    foreach ($i in 1..6) {
        Write-Lines "$history\CHANGELOG.md" (@('# Changes') + (1..$i | ForEach-Object { "- change $_" }))
        Save-Commit "Changelog entry $i"
    }
    # A stash, then changes staged, unstaged, deleted, renamed and untracked.
    Write-Lines "$history\README.md" @('# Shop', '', 'Work in progress that went into a stash.')
    Invoke-Git stash push -q -m 'Half-done README'
    Write-Lines "$history\src\cart.rs" @('pub struct Cart {', '    items: Vec<u32>,', '    discount: u32,', '}')
    Invoke-Git add src/cart.rs
    Write-Lines "$history\README.md" @('# Shop', '', 'A small online shop, now with payments.')
    Invoke-Git mv src/login.rs src/auth.rs
    Remove-Item "$history\src\cache.rs" -ErrorAction SilentlyContinue
    Write-Lines "$history\notes.txt" @('Remember to update the docs.')
    Write-Lines "$history\logo.svg" @('<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><circle cx="32" cy="32" r="28" fill="#ffc107"/></svg>')

    # --- conflict: a merge stopped halfway with two files in conflict ------------------------
    $conflict = New-Repo 'conflict'
    Write-Lines "$conflict\config.toml" @('[server]', 'port = 8080', 'host = "localhost"', '', '[log]', 'level = "info"')
    Write-Lines "$conflict\greeting.txt" @('Hello', 'and welcome', 'to the shop')
    Save-Commit 'Initial configuration'
    Invoke-Git checkout -q -b feature/tls
    Write-Lines "$conflict\config.toml" @('[server]', 'port = 8443', 'host = "0.0.0.0"', 'tls = true', '', '[log]', 'level = "info"')
    Write-Lines "$conflict\greeting.txt" @('Hi there', 'and welcome', 'to the secure shop')
    Save-Commit 'Serve over TLS' 'Marc Puig|marc@example.com'
    Invoke-Git checkout -q main
    Write-Lines "$conflict\config.toml" @('[server]', 'port = 9000', 'host = "localhost"', '', '[log]', 'level = "debug"')
    Write-Lines "$conflict\greeting.txt" @('Good morning', 'and welcome', 'to the shop')
    Save-Commit 'Debug logging on port 9000'
    & git merge feature/tls -m "Merge branch 'feature/tls'" 2>&1 | Out-Null
    if ($LASTEXITCODE -eq 0) { throw 'the merge was expected to stop on conflicts' }

    # --- submodules: a parent with the history repository inside -----------------------------
    $parent = New-Repo 'with-submodule'
    Write-Lines "$parent\README.md" @('# Parent', '', 'Has the shop as a submodule in vendor/shop.')
    Save-Commit 'Parent repository'
    Invoke-Git -c protocol.file.allow=always submodule add -q $history vendor/shop
    Save-Commit 'Add the shop as a submodule'

    # --- large: a working tree with many files, for the status and the tree ------------------
    $large = New-Repo 'large'
    $rng = [System.Random]::new(7)
    foreach ($i in 0..($Files - 1)) {
        $dir = "$large\module$($i % 100)\part$([math]::Floor($i / 100) % 20)"
        if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Force $dir | Out-Null }
        [System.IO.File]::WriteAllText("$dir\file$i.txt", "line $i`n")
    }
    Save-Commit "$Files files"
    # A few hundred changes spread through it.
    foreach ($j in 0..299) {
        $i = $rng.Next(0, $Files)
        $dir = "$large\module$($i % 100)\part$([math]::Floor($i / 100) % 20)"
        [System.IO.File]::AppendAllText("$dir\file$i.txt", "changed`n")
    }

    Write-Host "Repositories created in $Target"
    Get-ChildItem $Target -Directory | ForEach-Object { Write-Host "  $($_.FullName)" }
}
finally {
    Set-Location $start
}
