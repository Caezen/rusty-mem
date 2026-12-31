# Keeps a project's Claude Code notes somewhere other than this PC's default folder, on
# Windows. Claude Code runs it; notes.sh does the same on macOS and Linux. Needs only git,
# and only for sync.
#
#   notes.ps1 link <store> <name> [<project folder>]   the notes now live in <store>\<name>
#   notes.ps1 unlink [<project folder>]                back to a folder of this PC's own
#   notes.ps1 sync <store> [--quiet]                   share a store that is a git repository
#
# Nothing of yours is overwritten or deleted. --quiet is for a Claude Code hook.

$ErrorActionPreference = 'Stop'
$utf8 = New-Object Text.UTF8Encoding $false
$label = 'Rusty-Mem notes: '
$quiet = $false

# UTF-8 when another program reads it, the console's own way otherwise.
$out = [Console]::Out
$err = [Console]::Error
if ([Console]::IsOutputRedirected) {
    $out = New-Object IO.StreamWriter ([Console]::OpenStandardOutput()), $utf8
    $out.AutoFlush = $true
}
if ([Console]::IsErrorRedirected) {
    $err = New-Object IO.StreamWriter ([Console]::OpenStandardError()), $utf8
    $err.AutoFlush = $true
}

function Say($text) { if (-not $quiet) { $out.WriteLine($text) } }

# The current folder. Windows PowerShell started in a folder with [ ] in its name says it is
# in its own, while the process is still where it was started.
function Get-Here {
    $here = (Get-Location).ProviderPath
    if ($here -eq $PSHOME) { $here = [Environment]::CurrentDirectory }
    $here
}

function Get-FullName($path) {
    if (-not [IO.Path]::IsPathRooted($path)) { $path = [IO.Path]::Combine((Get-Here), $path) }
    $full = [IO.Path]::GetFullPath($path)
    if ($full.Length -gt 3) { $full = $full.TrimEnd('\') }
    $full
}

function Test-Inside($path, $folder) {
    "$path\".StartsWith("$folder\", [StringComparison]::OrdinalIgnoreCase)
}

# The attributes of the thing itself, so that a link to nowhere is still there.
function Get-Attribute($path) {
    try { [IO.File]::GetAttributes($path) } catch { $null }
}

# Where a junction or symbolic link points; nothing for anything else.
function Get-LinkTarget($path) {
    if ($null -eq (Get-Attribute $path)) { return }
    $item = Get-Item -LiteralPath $path -Force
    if ($item.LinkType -ne 'Junction' -and $item.LinkType -ne 'SymbolicLink') { return }
    $target = [string]@($item.Target)[0]
    $target = $target -replace '^(\\\?\?\\|\\\\\?\\)', '' -replace '^UNC\\', '\\'
    $target.TrimEnd('\')
}

# The main git working folder above $start, or $start itself outside git (src/project.rs).
function Get-MainRoot($start) {
    for ($dir = $start; $dir; $dir = [IO.Path]::GetDirectoryName($dir)) {
        $dotGit = [IO.Path]::Combine($dir, '.git')
        if ([IO.Directory]::Exists($dotGit)) { return $dir }
        if (-not [IO.File]::Exists($dotGit)) { continue }
        # A worktree belongs to its repository; a submodule has no commondir.
        $pointer = [IO.File]::ReadAllText($dotGit).Trim()
        if (-not $pointer.StartsWith('gitdir:')) { return $dir }
        $gitDir = [IO.Path]::Combine($dir, $pointer.Substring(7).Trim())
        $commonFile = [IO.Path]::Combine($gitDir, 'commondir')
        if (-not [IO.File]::Exists($commonFile)) { return $dir }
        $common = Get-FullName ([IO.Path]::Combine($gitDir, [IO.File]::ReadAllText($commonFile).Trim()))
        if ([IO.Path]::GetFileName($common) -eq '.git') { return [IO.Path]::GetDirectoryName($common) }
        return $common
    }
    $start
}

# The project's memory folder in Claude Code's folders.
function Get-MemoryFolder($project) {
    if (-not $project) { $project = Get-Here }
    $start = Get-FullName $project
    if (-not [IO.Directory]::Exists($start)) { throw "there is no folder $start" }
    $claude = $env:CLAUDE_CONFIG_DIR
    if (-not $claude) { $claude = Join-Path $env:USERPROFILE '.claude' }
    $projects = Join-Path (Get-FullName $claude) 'projects'
    $key = (Get-MainRoot $start) -replace '[^A-Za-z0-9]', '-'
    $folder = Join-Path $projects $key
    # Claude Code cuts a longer name to 200 characters and adds to it.
    if ($key.Length -gt 200 -and -not [IO.Directory]::Exists($folder)) {
        $found = @()
        if ([IO.Directory]::Exists($projects)) {
            $found = @([IO.Directory]::GetDirectories($projects, $key.Substring(0, 200) + '*'))
        }
        if ($found.Count -ne 1) {
            throw "the project's path is too long to tell which folder in $projects is its own ($($found.Count) could be); nothing was changed"
        }
        $folder = $found[0]
    }
    Join-Path $folder 'memory'
}

# The files under a folder, as paths within it. Links and .git are left where they are.
function Get-NoteFile($root, $within) {
    foreach ($item in Get-ChildItem -LiteralPath (Join-Path $root $within) -Force) {
        $rel = if ($within) { "$within\$($item.Name)" } else { $item.Name }
        if ($item.Name -eq '.git') {
            Say "Not copied, as it belongs to git: $rel"
        } elseif ($item.LinkType -eq 'Junction' -or $item.LinkType -eq 'SymbolicLink') {
            Say "Not copied, as it is a link: $rel"
        } elseif ($item.PSIsContainer) {
            Get-NoteFile $root $rel
        } else {
            $rel
        }
    }
}

function Test-SameFile($a, $b) {
    [IO.File]::Exists($b) -and
        [Convert]::ToBase64String([IO.File]::ReadAllBytes($a)) -ceq [Convert]::ToBase64String([IO.File]::ReadAllBytes($b))
}

# Appends the lines of $from that the index $to lacks.
function Add-IndexLine($from, $to) {
    $seen = New-Object Collections.Generic.HashSet[string]
    foreach ($line in [IO.File]::ReadAllLines($to)) { [void]$seen.Add($line) }
    $new = @([IO.File]::ReadAllLines($from) | Where-Object { $_ -ne '' -and $seen.Add($_) })
    if ($new.Count -eq 0) { return }
    $text = [IO.File]::ReadAllText($to)
    $start = if ($text -and -not $text.EndsWith("`n")) { "`n" } else { '' }
    [IO.File]::AppendAllText($to, $start + ($new -join "`n") + "`n", $utf8)
    Say "Added $($new.Count) line(s) to MEMORY.md."
}

# Copies the notes in $from into $to and never overwrites.
function Merge-Note($from, $to) {
    $machine = $env:COMPUTERNAME -replace '[^A-Za-z0-9_-]', '-'
    foreach ($rel in Get-NoteFile $from '') {
        # A line said by Get-NoteFile goes to the output stream only through $out.
        $source = Join-Path $from $rel
        $copy = Join-Path $to $rel
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($copy))
        if ($null -eq (Get-Attribute $copy)) {
            [IO.File]::Copy($source, $copy, $false)
        } elseif (Test-SameFile $source $copy) {
            continue
        } elseif ($rel -eq 'MEMORY.md') {
            Add-IndexLine $source $copy
        } else {
            $extension = [IO.Path]::GetExtension($rel)
            $base = $rel.Substring(0, $rel.Length - $extension.Length) + ".from-$machine"
            $other = "$base$extension"
            for ($n = 2; $null -ne (Get-Attribute (Join-Path $to $other)); $n++) {
                if (Test-SameFile $source (Join-Path $to $other)) { break }
                $other = "$base-$n$extension"
            }
            if (Test-SameFile $source (Join-Path $to $other)) { continue }
            [IO.File]::Copy($source, (Join-Path $to $other), $false)
            Say "Kept this PC's copy of $rel as ${other}: the store's differs."
        }
    }
}

# Runs a program and gathers what it says. A $null in $vars removes a variable.
function Invoke-Program($file, $arguments, $vars) {
    $info = New-Object Diagnostics.ProcessStartInfo
    $info.FileName = $file
    $info.Arguments = $arguments
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = $utf8
    $info.StandardErrorEncoding = $utf8
    foreach ($name in $vars.Keys) {
        if ($null -eq $vars[$name]) { $info.EnvironmentVariables.Remove($name) }
        else { $info.EnvironmentVariables[$name] = [string]$vars[$name] }
    }
    $process = [Diagnostics.Process]::Start($info)
    $errors = $process.StandardError.ReadToEndAsync()
    $said = $process.StandardOutput.ReadToEnd()
    $process.WaitForExit()
    @{ Code = $process.ExitCode; Out = $said.TrimEnd(); Err = $errors.Result.TrimEnd() }
}

# A junction works without any rights, but not to the network.
function Set-Link($link, $target) {
    $network = $target.StartsWith('\\') -or
        (New-Object IO.DriveInfo $target.Substring(0, 1)).DriveType -eq 'Network'
    $kind = if ($network) { '/D' } else { '/J' }
    $made = Invoke-Program $env:ComSpec "/d /v:off /s /c `"mklink $kind `"$link`" `"$target`"`"" @{}
    if ($made.Code -ne 0) {
        $why = $made.Err
        if ($network) { $why = 'a link to a network folder needs Windows Developer Mode to be turned on' }
        throw $why
    }
}

function Connect-Note($store, $name, $project) {
    if ($name -notmatch '^[A-Za-z0-9 _-][A-Za-z0-9 ._-]*\z' -or $name -match '[ .]\z' -or
        $name -match '^(CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9]) *(\.|\z)') {
        throw "'$name' cannot be used as a name: use letters, digits, spaces, . _ and -, not starting with a dot and not a name Windows keeps for itself"
    }
    if ($store -notmatch '^([A-Za-z]:[\\/]|\\\\)' -or -not [IO.Directory]::Exists($store)) {
        throw "the store must be the full path of a folder that exists: $store"
    }
    $store = Get-FullName $store
    $target = Join-Path $store $name
    $memory = Get-MemoryFolder $project

    $linked = Get-LinkTarget $memory
    if (Test-Inside $store $memory) { throw "the store must not be inside the project's memory folder" }
    if ($linked) {
        if ($linked -eq $target) { Say "Already linked to $target; nothing was changed."; return }
        throw "$memory is already linked to $linked; unlink it first. Nothing was changed"
    }
    if (Test-Inside $target $memory) { throw "the store must not be inside the project's memory folder" }
    if ([IO.File]::Exists($memory)) { throw "$memory is a file; nothing was changed" }
    if ([IO.File]::Exists($target)) { throw "$target is a file; nothing was changed" }

    [void][IO.Directory]::CreateDirectory($target)
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($memory))
    $before = $null
    if ([IO.Directory]::Exists($memory)) {
        Merge-Note $memory $target
        $stamp = "$memory.before-link-$(Get-Date -Format 'yyyyMMdd-HHmmss')"
        $before = $stamp
        for ($n = 2; $null -ne (Get-Attribute $before); $n++) { $before = "$stamp-$n" }
        [IO.Directory]::Move($memory, $before)
    }
    $probe = ".rusty-mem-probe-$PID"
    try {
        Set-Link $memory $target
        [IO.File]::WriteAllText((Join-Path $target $probe), $probe)
        if ([IO.File]::ReadAllText((Join-Path $memory $probe)) -ne $probe) { throw 'the link does not lead to the store' }
    } catch {
        $why = $_.Exception.Message
        # Removes a link only, never what it leads to.
        if (Get-LinkTarget $memory) { [IO.Directory]::Delete($memory, $false) }
        if ($before) { [IO.Directory]::Move($before, $memory) }
        throw "could not link $memory to $target, so the folder is as it was: $why"
    } finally {
        [IO.File]::Delete((Join-Path $target $probe))
    }
    Say "Linked $memory to $target."
    if ($before) { Say "The folder that was there is now $before." }
}

function Disconnect-Note($project) {
    $memory = Get-MemoryFolder $project
    $target = Get-LinkTarget $memory
    if (-not $target) { Say "$memory is not a link; nothing was changed."; return }
    if (-not [IO.Directory]::Exists($target)) { throw "$target cannot be read, so the link was left" }
    $copy = "$memory.unlinking-$PID"
    $old = "$memory.old-link-$PID"
    [void][IO.Directory]::CreateDirectory($copy)
    foreach ($rel in Get-NoteFile $target '') {
        $file = Join-Path $copy $rel
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($file))
        [IO.File]::Copy((Join-Path $target $rel), $file, $false)
    }
    [IO.Directory]::Move($memory, $old)
    try { [IO.Directory]::Move($copy, $memory) }
    catch { [IO.Directory]::Move($old, $memory); throw }
    [IO.Directory]::Delete($old, $false)
    Say "Unlinked $memory; it holds a copy of $target."
}

# One argument as a Windows program reads it.
function Format-Argument($text) {
    if ($text -notmatch '[\s"]' -and $text) { return $text }
    '"' + ($text -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"'
}

# git with no prompts and no waiting for ever. Never named Git, which would call itself.
function Invoke-GitRun([string[]]$arguments, $vars = @{}) {
    $all = @{
        GIT_TERMINAL_PROMPT = '0'; GIT_HTTP_LOW_SPEED_LIMIT = '1000'; GIT_HTTP_LOW_SPEED_TIME = '10'
        LC_ALL = 'C'; GIT_DIR = $null; GIT_WORK_TREE = $null; GIT_INDEX_FILE = $null
    }
    foreach ($name in $vars.Keys) { $all[$name] = $vars[$name] }
    $line = @($arguments | ForEach-Object { Format-Argument $_ }) -join ' '
    Invoke-Program 'git' $line $all
}

# The line of git's complaint that says most, without any password in an address.
function Get-Reason($result) {
    $lines = @($result.Err -split "`r?`n" | Where-Object { $_ })
    $line = @($lines | Where-Object { $_ -match '^(fatal|error):' }) + $lines + @('git failed')
    $line[0] -replace '://[^/@ ]*@', '://'
}

# The https address to try without signing in; nothing for a folder.
function Get-CheckAddress($url) {
    if ($url -match '^file://') { return }
    if ($url -match '^(https?)://([^/]*@)?([^/]*)(.*)$') { return "$($Matches[1])://$($Matches[3])$($Matches[4])" }
    if ($url -match '^(ssh|git\+ssh|ssh\+git)://([^/]*@)?(\[[^\]]*\]|[^/:]*)(:[0-9]*)?/(.*)$') {
        return "https://$($Matches[3])/$($Matches[5])"
    }
    if ($url -notmatch '://|::') {
        if ($url -match '^([A-Za-z]:|[\\/.~])') { return }
        if ($url -match '^([^/\\@]*@)?([^/\\:]+):/*(.*)$') { return "https://$($Matches[2])/$($Matches[3])" }
        return
    }
    throw 'origin has an address that cannot be checked for privacy; nothing was pushed'
}

# Refuses to go on if anyone could read $url without signing in.
function Assert-Private($store, $url) {
    $address = Get-CheckAddress $url
    if (-not $address) { return }
    $temp = Join-Path ([IO.Path]::GetTempPath()) "rusty-mem-check-$([Guid]::NewGuid().ToString('N'))"
    # Settings that could supply a password are all left behind; these cannot.
    $keep = @()
    foreach ($name in 'http.sslBackend', 'http.sslCAInfo', 'http.proxy') {
        $value = (Invoke-GitRun @('-C', $store, 'config', '--get', $name)).Out
        if ($value) { $keep += '-c', "$name=$value" }
    }
    $bare = @{
        HOME = $temp; USERPROFILE = $temp; XDG_CONFIG_HOME = $temp
        GIT_CONFIG_NOSYSTEM = '1'; GIT_CONFIG_GLOBAL = 'NUL'; GIT_CONFIG = $null
        GIT_CONFIG_PARAMETERS = $null; GIT_CONFIG_COUNT = $null; GIT_ASKPASS = $null; SSH_ASKPASS = $null
    }
    try {
        $made = Invoke-GitRun @('init', '--quiet', '--bare', $temp) $bare
        if ($made.Code -ne 0) { throw "could not check that origin is private: $(Get-Reason $made)" }
        $read = Invoke-GitRun (@("--git-dir=$temp", '-c', 'credential.helper=') + $keep + @('ls-remote', $address)) $bare
    } finally {
        Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
    }
    if ($read.Code -eq 0) {
        throw "$address can be read by anyone without signing in, so nothing was pushed; make the repository private"
    }
    if ($read.Err -match 'could not read (Username|Password)|terminal prompts disabled|Authentication failed|returned error: (401|403|404)|repository .*not found') {
        return
    }
    if ($read.Err -match 'resolve host|connect|timed out|too slow') {
        throw "could not reach $address to check that it is private (offline?); nothing was pushed"
    }
    throw "could not check that $address is private, so nothing was pushed: $(Get-Reason $read)"
}

function Sync-Note($store) {
    if (-not [IO.Directory]::Exists($store)) { throw "there is no folder $store" }
    $store = Get-FullName $store
    $in = @('-C', $store, '-c', 'core.quotepath=false')
    $at = Invoke-GitRun ($in + @('rev-parse', '--is-inside-work-tree', '--show-cdup'))
    if ($at.Code -ne 0 -or $at.Out -cne 'true') { throw "$store is not the top of a git repository" }
    $gitDir = (Invoke-GitRun ($in + @('rev-parse', '--git-dir'))).Out
    $gitDir = [IO.Path]::Combine($store, $gitDir)

    $lock = Join-Path $gitDir 'rusty-mem-notes.lock'
    if ([IO.File]::Exists($lock) -and ([DateTime]::UtcNow - [IO.File]::GetLastWriteTimeUtc($lock)).TotalMinutes -gt 10) {
        [IO.File]::Delete($lock)
    }
    try { [IO.File]::Open($lock, 'CreateNew').Dispose() }
    catch [IO.IOException] {
        if ([IO.File]::Exists($lock)) { return }
        throw
    }
    try { Sync-Store $store $in $gitDir } finally { [IO.File]::Delete($lock) }
}

function Sync-Store($store, $in, $gitDir) {
    foreach ($busy in 'rebase-merge', 'rebase-apply', 'MERGE_HEAD', 'CHERRY_PICK_HEAD', 'REVERT_HEAD') {
        if (Test-Path -LiteralPath (Join-Path $gitDir $busy)) {
            throw "a rebase or merge is in progress in $store; finish it first. Nothing was changed"
        }
    }
    if ((Invoke-GitRun ($in + @('ls-files', '-u'))).Out) {
        throw "there are unresolved conflicts in $store; nothing was changed"
    }
    $head = Invoke-GitRun ($in + @('symbolic-ref', '-q', '--short', 'HEAD'))
    if ($head.Code -ne 0) { throw "$store is not on a branch (detached HEAD); nothing was changed" }
    $branch = $head.Out
    if ((Invoke-GitRun ($in + @('remote', 'get-url', 'origin'))).Code -ne 0) {
        throw "$store has no remote called origin"
    }
    $nested = @((Invoke-GitRun ($in + @('ls-files', '-o', '--exclude-standard'))).Out -split "`n" | Where-Object { $_.EndsWith('/') })
    $nested += @((Invoke-GitRun ($in + @('ls-files', '-s'))).Out -split "`n" | Where-Object { $_.StartsWith('160000 ') } |
        ForEach-Object { ($_ -split "`t")[1] })
    if ($nested) {
        throw "there is another git repository inside the store ($($nested[0].TrimEnd('/'))); move it out. Nothing was changed"
    }

    $who = @()
    if (-not (Invoke-GitRun ($in + @('config', 'user.name'))).Out) { $who += '-c', 'user.name=Rusty-Mem notes' }
    if (-not (Invoke-GitRun ($in + @('config', 'user.email'))).Out) { $who += '-c', 'user.email=notes@rusty-mem.invalid' }

    $added = Invoke-GitRun ($in + @('add', '-A'))
    if ($added.Code -ne 0) { throw "could not stage the notes: $(Get-Reason $added)" }
    if ((Invoke-GitRun ($in + @('diff', '--cached', '--quiet'))).Code -ne 0) {
        $message = "notes: $env:COMPUTERNAME $(Get-Date -Format 'yyyy-MM-dd HH:mm')"
        $done = Invoke-GitRun ($in + $who + @('commit', '--quiet', '-m', $message))
        if ($done.Code -ne 0) { throw "could not commit the notes: $(Get-Reason $done)" }
    }

    # Both, as they may differ.
    $urls = @((Invoke-GitRun ($in + @('remote', 'get-url', '--all', 'origin'))).Out -split "`n")
    $urls += @((Invoke-GitRun ($in + @('remote', 'get-url', '--push', '--all', 'origin'))).Out -split "`n")
    foreach ($url in $urls | Select-Object -Unique) { Assert-Private $store $url }

    $remote = @{}
    if ($env:GIT_SSH_COMMAND -eq $null -and $env:GIT_SSH -eq $null -and
        -not (Invoke-GitRun ($in + @('config', 'core.sshCommand'))).Out) {
        $remote['GIT_SSH_COMMAND'] = 'ssh -o BatchMode=yes -o ConnectTimeout=10'
    }
    # A hook has nobody to answer a sign-in window.
    if ($quiet) { $remote['GCM_INTERACTIVE'] = 'never' }

    $there = Invoke-GitRun ($in + @('ls-remote', '--heads', 'origin', "refs/heads/$branch")) $remote
    if ($there.Code -ne 0) { throw "could not reach origin: $(Get-Reason $there)" }
    if ($there.Out) {
        $pulled = Invoke-GitRun ($in + $who + @('pull', '--quiet', '--rebase', '--no-autostash', 'origin', $branch)) $remote
        if ($pulled.Code -ne 0) {
            if ((Test-Path -LiteralPath (Join-Path $gitDir 'rebase-merge')) -or
                (Test-Path -LiteralPath (Join-Path $gitDir 'rebase-apply'))) {
                $files = (Invoke-GitRun ($in + @('diff', '--name-only', '--diff-filter=U'))).Out -split "`n" -join ', '
                [void](Invoke-GitRun ($in + @('rebase', '--abort')))
                throw "conflict in $files; the files are as they were and this PC's changes are committed but not pushed"
            }
            throw "could not pull from origin: $(Get-Reason $pulled)"
        }
    }
    # Nothing to push from a repository with no commit.
    if ((Invoke-GitRun ($in + @('rev-parse', '-q', '--verify', 'HEAD'))).Code -eq 0) {
        $pushed = Invoke-GitRun ($in + @('push', '--quiet', '--no-follow-tags', '-u', 'origin', "refs/heads/${branch}:refs/heads/$branch")) $remote
        if ($pushed.Code -ne 0) { throw "could not push to origin: $(Get-Reason $pushed)" }
    }
    Say "Notes synced: $store"
}

$command, $rest = $args
$rest = @($rest | Where-Object { $null -ne $_ })
if ($command -ceq 'sync') {
    $label = 'Rusty-Mem notes sync: '
    $quiet = $rest -ccontains '--quiet'
    $rest = @($rest | Where-Object { $_ -cne '--quiet' })
}
try {
    if ($command -ceq 'link' -and ($rest.Count -eq 2 -or $rest.Count -eq 3)) {
        Connect-Note $rest[0] $rest[1] $rest[2]
    } elseif ($command -ceq 'unlink' -and $rest.Count -le 1) {
        Disconnect-Note $rest[0]
    } elseif ($command -ceq 'sync' -and $rest.Count -eq 1) {
        Sync-Note $rest[0]
    } else {
        $out.WriteLine(@'
usage: notes.ps1 link <store> <name> [<project folder>]
       notes.ps1 unlink [<project folder>]
       notes.ps1 sync <store> [--quiet]
'@)
        exit 2
    }
} catch {
    $line = $label + ($_.Exception.Message -replace '\s*[\r\n]+\s*', ' ')
    if ($quiet) { $out.WriteLine($line) } else { $err.WriteLine($line); exit 1 }
}
exit 0
