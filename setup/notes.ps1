# Keeps a project's Claude Code notes somewhere other than this PC's default folder, on
# Windows. Claude Code runs it; notes.sh does the same on macOS and Linux. Needs only git,
# and only for sync.
#
#   notes.ps1 link <store> <name> [<project folder>]   the notes now live in <store>\<name>
#   notes.ps1 unlink [<project folder>]                back to a folder of this PC's own
#   notes.ps1 sync <store> [--quiet]                   share a store that is a git repository
#
# Only notes (*.md) are copied and shared, and nothing of yours is overwritten or deleted.
# --quiet is for a Claude Code hook.
#
# long-file: ok - it is downloaded and run as one file, so it cannot be split, and packing
# the privacy and clearing-up code tighter would make it harder to check.

$ErrorActionPreference = 'Stop'
$utf8 = New-Object Text.UTF8Encoding $false
$label = 'Rusty-Mem notes: '
$quiet = $false
$deadline = $null
# For every git: no prompts, no waiting on a silent server.
$gitVars = @{
    GIT_TERMINAL_PROMPT = '0'; GIT_HTTP_LOW_SPEED_LIMIT = '1000'; GIT_HTTP_LOW_SPEED_TIME = '10'
    LC_ALL = 'C'; GIT_DIR = $null; GIT_WORK_TREE = $null; GIT_INDEX_FILE = $null
}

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
        if ($rel -notlike '*.md') { Say "Left in the kept folder, as it is not a note: $rel"; continue }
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

# Runs a program and gathers what it says. A $null in $vars removes a variable. Past the
# deadline, it and all it started are stopped.
function Invoke-Program($file, $arguments, $vars, $stream) {
    $info = New-Object Diagnostics.ProcessStartInfo -Property @{
        FileName = $file; Arguments = $arguments; UseShellExecute = $false; CreateNoWindow = $true
        RedirectStandardOutput = $true; RedirectStandardError = $true
        StandardOutputEncoding = $utf8; StandardErrorEncoding = $utf8
    }
    foreach ($name in $vars.Keys) {
        if ($null -eq $vars[$name]) { $info.EnvironmentVariables.Remove($name) }
        else { $info.EnvironmentVariables[$name] = [string]$vars[$name] }
    }
    $process = [Diagnostics.Process]::Start($info)
    # Into $stream for a file's bytes, which must not be read as text.
    if ($stream) { $said = $process.StandardOutput.BaseStream.CopyToAsync($stream) }
    else { $said = $process.StandardOutput.ReadToEndAsync() }
    $errors = $process.StandardError.ReadToEndAsync()
    $left = -1
    if ($deadline) { $left = [int][Math]::Max(0, ($deadline - [DateTime]::UtcNow).TotalMilliseconds) }
    if (-not $process.WaitForExit($left)) {
        # Some of the family may be gone already; its complaint must not end the script.
        $ErrorActionPreference = 'Continue'
        & "$env:SystemRoot\System32\taskkill.exe" /T /F /PID $process.Id 2>&1 | Out-Null
        [void]$process.WaitForExit(1000)
        throw (New-Object TimeoutException)
    }
    $said.Wait()
    @{ Code = $process.ExitCode; Out = ([string]$said.Result).TrimEnd(); Err = $errors.Result.TrimEnd() }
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
    $had = @(Get-ChildItem -LiteralPath $target -Recurse -Force -File |
        Where-Object { $_.Name -like '*.md' -and $_.Name -ne 'MEMORY.md' }).Count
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
    if ($had) { Say "$target already had $had notes; this project now shares them." }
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
    foreach ($rel in Get-NoteFile $target '' | Where-Object { $_ -like '*.md' }) {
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
function Invoke-GitRun([string[]]$arguments, $vars = @{}, $stream) {
    $all = $gitVars.Clone()
    foreach ($name in $vars.Keys) { $all[$name] = $vars[$name] }
    if ($quiet) { $arguments = @('-c', 'core.askPass=') + $arguments }
    Invoke-Program 'git' (@($arguments | ForEach-Object { Format-Argument $_ }) -join ' ') $all $stream
}

# git in the store.
function Invoke-Store([string[]]$arguments, $stream) {
    Invoke-GitRun (@('-C', $store, '-c', 'core.quotepath=false') + $arguments) @{} $stream
}

# A file of a commit as git would write it out; nothing if the commit has none.
function Get-Blob($name) {
    $bytes = New-Object IO.MemoryStream
    if ((Invoke-Store @('cat-file', '--filters', $name) $bytes).Code -eq 0) { , $bytes.ToArray() }
}

function Get-Line($result) { @($result.Out -split "`n" | Where-Object { $_ }) }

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

# Goes on only if the server asks anyone who is not signed in to do so.
function Assert-Private($url, $config) {
    $address = Get-CheckAddress $url
    if (-not $address) { return }
    $temp = Join-Path ([IO.Path]::GetTempPath()) "rusty-mem-check-$([Guid]::NewGuid().ToString('N'))"
    # Settings that could supply a password are all left behind; these cannot.
    $keep = @()
    foreach ($name in 'http.sslbackend', 'http.sslcainfo', 'http.proxy') {
        if ($config[$name]) { $keep += '-c', "$name=$($config[$name])" }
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
    # Only the same server asking for a sign-in counts, not one it sends us on to.
    $server = $address -replace '^[a-z]+://', '' -replace '/.*$', ''
    if ($read.Err -match "(could not read (Username|Password) for|Authentication failed for) '[a-z]+://([^/@']*@)?([^/']+)" -and
        $Matches[4] -eq $server) { return }
    if ($read.Err -match 'resolve host|(failed|not|n.t) connect|timed out|too slow') {
        throw "could not reach $address to check that it is private (offline?); nothing was pushed"
    }
    throw "could not confirm that $address is private, so nothing was pushed: $(Get-Reason $read)"
}

# Refuses names that would be one file on Windows or macOS and two elsewhere.
function Assert-Case($paths) {
    $seen = @{}
    foreach ($path in $paths) {
        $name = ''
        foreach ($part in $path -split '/') {
            $name = if ($name) { "$name/$part" } else { $part }
            if (-not $seen.ContainsKey($name)) { $seen[$name] = $name }
            elseif ($seen[$name] -cne $name) {
                throw "these names differ only in case: $($seen[$name]), $name; rename one. Nothing was pushed"
            }
        }
    }
}

# The names in a commit's tree; none for no commit.
function Get-Name($commit) {
    if ($commit) { Get-Line (Invoke-Store @('ls-tree', '-r', '--name-only', $commit)) }
}

# Removes the worktree a merge is made in. It is ours alone and holds nothing of the user's.
function Remove-Merge($path) {
    if (Get-LinkTarget $path) { throw "$path is a link; remove it. Nothing was changed" }
    $remove = @('worktree', 'remove', '--force', '--force', $path)
    [void](Invoke-Store $remove)
    if ([IO.Directory]::Exists($path)) {
        [IO.Directory]::Delete($path, $true)
        [void](Invoke-Store $remove)
    }
}

# A fast-forward that was killed can leave a note cut short, which must not be taken for the
# user's own change. Only a file that is the start of what was being written is written again.
function Repair-Note($marker) {
    if (-not [IO.File]::Exists($marker)) { return }
    $target = [IO.File]::ReadAllText($marker).Trim()
    if ($target -match '^[0-9a-f]{40,64}$' -and (Invoke-Store @('cat-file', '-e', "$target^{commit}")).Code -eq 0) {
        $at = (Invoke-Store @('rev-parse', '-q', '--verify', 'HEAD')).Out
        if (-not $at -or (Invoke-Store @('merge-base', '--is-ancestor', $target, $at)).Code -ne 0) {
            $paths = if ($at) { Get-Line (Invoke-Store @('diff', '--name-only', '--no-renames', $at, $target)) }
            else { Get-Name $target }
            foreach ($path in $paths | Where-Object { $_ -like '*.md' }) {
                $file = Join-Path $store $path
                if (-not [IO.File]::Exists($file) -or (Get-LinkTarget $file)) { continue }
                $want = Get-Blob "${target}:$path"
                $live = [IO.File]::ReadAllBytes($file)
                if ($null -eq $want -or $live.Length -ge $want.Length -or
                    [Convert]::ToBase64String($want, 0, $live.Length) -cne [Convert]::ToBase64String($live)) { continue }
                $had = if ($at) { Get-Blob "${at}:$path" }
                if ($null -ne $had -and [Convert]::ToBase64String($had) -ceq [Convert]::ToBase64String($live)) { continue }
                [IO.File]::WriteAllBytes("$file.tmp-$PID", $want)
                [IO.File]::Replace("$file.tmp-$PID", $file, [NullString]::Value)
            }
        }
    }
    [IO.File]::Delete($marker)
}

# Merges $theirs into $ours away from the notes, and gives the commit that results.
function Merge-Aside($ours, $theirs, $who) {
    $path = Join-Path $gitDir 'rusty-mem-merge'
    Remove-Merge $path
    $noHooks = @('-c', 'core.hooksPath=/dev/null', '-c', 'rerere.enabled=false')
    $made = Invoke-Store ($noHooks + @('worktree', 'add', '--quiet', '--detach', $path, $ours))
    if ($made.Code -ne 0) { throw "could not merge origin's changes: $(Get-Reason $made)" }
    $in = @('-C', $path, '-c', 'core.quotepath=false') + $noHooks
    $done = Invoke-GitRun ($in + $who + @('merge', '--quiet', '--no-ff',
        '--allow-unrelated-histories', '--no-gpg-sign', '--no-verify-signatures', '-m', 'notes: merge', $theirs))
    $merged = $null; $files = $null
    if ($done.Code -eq 0) { $merged = (Invoke-GitRun ($in + @('rev-parse', 'HEAD'))).Out }
    else { $files = (Get-Line (Invoke-GitRun ($in + @('diff', '--name-only', '--diff-filter=U')))) -join ', ' }
    Remove-Merge $path
    if ($files) { throw "conflict in $files; the files are as they were and this PC's changes are committed but not pushed" }
    if (-not $merged) { throw "could not merge origin's changes: $(Get-Reason $done)" }
    $merged
}

function Sync-Note($store) {
    $limit = if ($quiet) { 25 } else { 120 }
    # Counted from when PowerShell started; three seconds are kept back to clear up in.
    $script:deadline = (Get-Process -Id $PID).StartTime.ToUniversalTime().AddSeconds($limit - 3)
    if (-not [IO.Directory]::Exists($store)) { throw "there is no folder $store" }
    $store = Get-FullName $store
    $at = Invoke-Store @('rev-parse', '--is-inside-work-tree', '--git-dir', '--show-cdup')
    $lines = @($at.Out -split "`n")
    if ($at.Code -ne 0 -or $lines[0] -cne 'true' -or $lines[2]) { throw "$store is not the top of a git repository" }
    $gitDir = [IO.Path]::Combine($store, $lines[1])

    # One at a time. The lock names its process, so that one left behind is not waited for.
    $lock = Join-Path $gitDir 'rusty-mem-notes.lock'
    if ([IO.File]::Exists($lock)) {
        $owner = 0
        try { [void][int]::TryParse([IO.File]::ReadAllText($lock).Trim(), [ref]$owner) } catch [IO.IOException] { }
        if (($owner -and -not (Get-Process -Id $owner -ErrorAction SilentlyContinue)) -or
            ([DateTime]::UtcNow - [IO.File]::GetLastWriteTimeUtc($lock)).TotalMinutes -gt 10) {
            [IO.File]::Delete($lock)
        }
    }
    try {
        $file = [IO.File]::Open($lock, 'CreateNew')
        $file.Write($utf8.GetBytes("$PID"), 0, "$PID".Length)
        $file.Dispose()
    } catch [IO.IOException] {
        if (-not [IO.File]::Exists($lock)) { throw }
        if ($quiet) { return }
        throw 'another sync is running'
    }
    try { Sync-Store }
    catch [TimeoutException] { throw "gave up after $limit seconds; it will try again next time" }
    finally { [IO.File]::Delete($lock) }
}

# Uses $store and $gitDir from Sync-Note.
function Sync-Store {
    foreach ($busy in 'rebase-merge', 'rebase-apply', 'MERGE_HEAD', 'CHERRY_PICK_HEAD', 'REVERT_HEAD') {
        if (Test-Path -LiteralPath (Join-Path $gitDir $busy)) {
            throw "a rebase or merge is in progress in $store; finish it first. Nothing was changed"
        }
    }
    # A git that was stopped leaves this behind. A newer one may still be at work.
    $index = Join-Path $gitDir 'index.lock'
    if ([IO.File]::Exists($index)) {
        if (([DateTime]::UtcNow - [IO.File]::GetLastWriteTimeUtc($index)).TotalMinutes -le 10) {
            throw "$index is there: another git may be at work, or one was stopped. It is removed once 10 minutes old; nothing was changed"
        }
        [IO.File]::Delete($index)
    }
    $marker = Join-Path $gitDir 'rusty-mem-notes.forward'
    Repair-Note $marker
    $config = @{}
    $wanted = '^(user\.name|user\.email|core\.sshcommand|http\.sslbackend|http\.sslcainfo|http\.proxy|remote\.origin\.url)$'
    foreach ($line in Get-Line (Invoke-Store @('config', '--get-regexp', $wanted))) {
        $key, $value = $line -split ' ', 2
        $config[$key] = $value
    }
    # $add are to be staged, $notes committed; $staged is set if the user has staged another file.
    $add = @(); $notes = @(); $staged = $false; $branch = $null; $head = $null
    $status = Invoke-Store @('status', '--porcelain=v2', '--branch', '--no-renames', '--untracked-files=all')
    if ($status.Code -ne 0) { throw "could not read the store: $(Get-Reason $status)" }
    foreach ($line in Get-Line $status) {
        if ($line -match '^# branch\.head (.*)') { $branch = $Matches[1]; continue }
        if ($line -match '^# branch\.oid ([0-9a-f]+)') { $head = $Matches[1]; continue }
        if ($line.StartsWith('#')) { continue }
        if ($line.StartsWith('u ')) { throw "there are unresolved conflicts in $store; nothing was changed" }
        $new = $line.StartsWith('? ')
        $path = if ($new) { $line.Substring(2) } else { ($line -split ' ', 9)[8] }
        if ($path.EndsWith('/')) {
            throw "there is another git repository inside the store ($($path.TrimEnd('/'))); move it out. Nothing was changed"
        }
        if ($path.StartsWith('"')) { throw "a file name cannot be handled: $path" }
        if (($path -like '*.md' -or $path -cmatch '(^|/)\.gitattributes$') -and
            -not (Get-LinkTarget (Join-Path $store $path))) {
            $notes += $path
            if ($new -or $line[3] -ne '.') { $add += $path }
        } elseif (-not $new -and $line[2] -ne '.') { $staged = $true }
    }
    if ($branch -eq '(detached)') { throw "$store is not on a branch (detached HEAD); nothing was changed" }
    if (-not $config['remote.origin.url']) { throw "$store has no remote called origin" }

    if ($null -eq $env:GIT_SSH_COMMAND -and $null -eq $env:GIT_SSH -and -not $config['core.sshcommand']) {
        $gitVars['GIT_SSH_COMMAND'] = 'ssh -o BatchMode=yes -o ConnectTimeout=10'
    }
    $who = @()
    if (-not $config['user.name']) { $who += '-c', 'user.name=Rusty-Mem notes' }
    if (-not $config['user.email']) { $who += '-c', 'user.email=notes@rusty-mem.invalid' }
    if ($notes) {
        $listed = [IO.Path]::GetTempFileName()
        $from = @("--pathspec-from-file=$listed", '--pathspec-file-nul')
        if ($add) {
            [IO.File]::WriteAllText($listed, ($add -join "`0"), $utf8)
            $added = Invoke-Store (@('--literal-pathspecs', 'add', '-A') + $from)
            if ($added.Code -ne 0) { throw "could not stage the notes: $(Get-Reason $added)" }
        }
        $message = "notes: $env:COMPUTERNAME $(Get-Date -Format 'yyyy-MM-dd HH:mm')"
        $commit = $who + @('--literal-pathspecs', 'commit', '--quiet', '-m', $message)
        if ($staged) {
            # Only the notes, so that whatever else is staged stays staged.
            [IO.File]::WriteAllText($listed, ($notes -join "`0"), $utf8)
            $commit += $from
        }
        $done = Invoke-Store $commit
        [IO.File]::Delete($listed)
        if ($done.Code -ne 0 -and "$($done.Out)$($done.Err)" -notmatch 'nothing to commit|no changes added') {
            throw "could not commit the notes: $(Get-Reason $done)"
        }
        $head = (Invoke-Store @('rev-parse', '-q', '--verify', 'HEAD')).Out
    }

    # One fetch tells all: what is there, or that there is no such branch yet.
    $there = $null
    $fetched = Invoke-Store @('fetch', '--quiet', '--no-tags', 'origin', "+refs/heads/${branch}:refs/remotes/origin/$branch")
    if ($fetched.Code -eq 0) {
        $there = ([IO.File]::ReadAllText((Join-Path $gitDir 'FETCH_HEAD')) -split '\s')[0]
    } elseif ($fetched.Err -notmatch "couldn't find remote ref") {
        throw "could not reach origin: $(Get-Reason $fetched)"
    }
    if ($there -eq $head -or (-not $there -and -not $head)) { Say "Notes synced: $store"; return }

    $base = if ($head -and $there) { (Invoke-Store @('merge-base', $head, $there)).Out }
    $ahead = $head -and $head -ne $base
    $behind = $there -and $there -ne $base
    # What the notes will be called afterwards: every name at either tip, less those that one
    # side has since renamed or deleted. Older commits do not count.
    $ours = [string[]]@(Get-Name $head)
    $theirs = [string[]]@(Get-Name $there)
    $kept = New-Object Collections.Generic.HashSet[string] (, $ours)
    $kept.IntersectWith($theirs)
    $gone = New-Object Collections.Generic.HashSet[string] (, [string[]]@(Get-Name $base))
    $gone.ExceptWith($kept)
    Assert-Case @($ours + $theirs | Where-Object { -not $gone.Contains($_) })

    if ($behind) {
        $next = $there
        if ($ahead) { $next = Merge-Aside $head $there $who }
        # git itself refuses to overwrite a file changed since the commit, if no setting of the
        # user's tells it otherwise. With no commit yet, it would still take an ignored file.
        $blocked = -not $head -and @($theirs | Where-Object { Test-Path -LiteralPath (Join-Path $store $_) })
        if (-not $blocked) {
            [IO.File]::WriteAllText($marker, $next)
            $moved = Invoke-Store @('merge', '--quiet', '--ff-only', '--no-squash', '--no-autostash',
                '--no-overwrite-ignore', '--no-verify-signatures', $next)
            # Kept when git failed otherwise, as it may have stopped part way.
            if ($moved.Code -eq 0 -or $moved.Err -match 'would be overwritten') { [IO.File]::Delete($marker) }
        }
        if ($blocked -or $moved.Code -ne 0) {
            $why = if ($quiet -or $blocked) { '' } else { ": $(Get-Reason $moved)" }
            throw "could not bring in origin's changes without overwriting a file here; nothing was pushed and it will try again next time$why"
        }
    }
    if ($ahead) {
        # Both, as they may differ.
        $urls = @(Get-Line (Invoke-Store @('remote', 'get-url', '--all', 'origin')))
        $urls += Get-Line (Invoke-Store @('remote', 'get-url', '--push', '--all', 'origin'))
        foreach ($url in $urls | Select-Object -Unique) { Assert-Private $url $config }
        $pushed = Invoke-Store @('push', '--quiet', '--no-follow-tags', '-u', 'origin', "refs/heads/${branch}:refs/heads/$branch")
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
    if ($quiet) {
        # A hook has nobody to answer, so no window may open.
        $gitVars += @{ GIT_ASKPASS = $null; SSH_ASKPASS = $null; SSH_ASKPASS_REQUIRE = 'never'; GCM_INTERACTIVE = 'never' }
    }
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
