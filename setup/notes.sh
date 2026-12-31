#!/bin/sh
# Keeps a project's Claude Code notes somewhere other than this computer's default folder,
# on macOS and Linux. Claude Code runs it; notes.ps1 does the same on Windows. Needs only
# git, and only for sync.
#
#   notes.sh link <store> <name> [<project folder>]   the notes now live in <store>/<name>
#   notes.sh unlink [<project folder>]                back to a folder of this computer's own
#   notes.sh sync <store> [--quiet]                   share a store that is a git repository
#
# Nothing of yours is overwritten or deleted. --quiet is for a Claude Code hook.

label='Rusty-Mem notes: '
quiet=

say() { [ -n "$quiet" ] || printf '%s\n' "$1"; }

die() {
    if [ -n "$quiet" ]; then
        printf '%s%s\n' "$label" "$1"
        exit 0
    fi
    printf '%s%s\n' "$label" "$1" >&2
    exit 1
}

usage() {
    printf '%s\n' 'usage: notes.sh link <store> <name> [<project folder>]' \
        '       notes.sh unlink [<project folder>]' \
        '       notes.sh sync <store> [--quiet]'
    exit 2
}

# Whether anything is there, a link to nowhere included.
there() { [ -e "$1" ] || [ -L "$1" ]; }

# Whether $1 is $2 or lies inside it.
inside() {
    case $1/ in "$2"/*) return 0 ;; esac
    return 1
}

# The main git working folder above $1, or $1 itself outside git (src/project.rs).
main_root() {
    dir=$1
    while :; do
        if [ -d "${dir%/}/.git" ]; then
            break
        fi
        if [ -f "${dir%/}/.git" ]; then
            # A worktree belongs to its repository; a submodule has no commondir.
            pointer=$(cat "${dir%/}/.git")
            case $pointer in gitdir:*) ;; *) break ;; esac
            pointer=${pointer#gitdir:}
            pointer=${pointer# }
            common=$(CDPATH= cd -- "$dir" && CDPATH= cd -- "$pointer" 2>/dev/null &&
                [ -f commondir ] && CDPATH= cd -- "$(cat commondir)" 2>/dev/null && pwd -P) || break
            dir=${common%/.git}
            break
        fi
        if [ "$dir" = / ]; then
            dir=$1
            break
        fi
        dir=$(dirname -- "$dir")
    done
    printf '%s\n' "$dir"
}

# Claude Code's name for a project's folder: every UTF-16 unit that is not an ASCII letter
# or digit becomes "-". Worked out from the UTF-8 bytes.
folder_name() {
    printf '%s' "$1" | od -An -v -tu1 | LC_ALL=C awk '{
        for (i = 1; i <= NF; i++) {
            b = $i + 0
            if ((b >= 48 && b <= 57) || (b >= 65 && b <= 90) || (b >= 97 && b <= 122)) printf "%c", b
            else if (b >= 240) printf "--"
            else if (b < 128 || b >= 192) printf "-"
        }
    }'
}

# Sets `memory` to the memory folder of the project in $1.
memory_folder() {
    case $(uname -s) in MINGW* | MSYS* | CYGWIN*) die 'on Windows, use notes.ps1 instead' ;; esac
    start=$(CDPATH= cd -- "${1:-.}" 2>/dev/null && pwd -P) || die "there is no folder $1"
    claude=${CLAUDE_CONFIG_DIR:-$HOME/.claude}
    case $claude in /*) ;; *) claude=$(pwd -P)/$claude ;; esac
    projects=${claude%/}/projects
    key=$(folder_name "$(main_root "$start")")
    folder=$projects/$key
    # Claude Code cuts a longer name to 200 characters and adds to it.
    if [ "${#key}" -gt 200 ] && [ ! -d "$folder" ]; then
        prefix=$(printf '%.200s' "$key")
        count=0
        for found in "$projects/$prefix"*; do
            [ -d "$found" ] || continue
            count=$((count + 1))
            folder=$found
        done
        [ "$count" -eq 1 ] ||
            die "the project's path is too long to tell which folder in $projects is its own ($count could be); nothing was changed"
    fi
    memory=$folder/memory
}

# The files under $1, one to a line, into the file $2. Links and .git are left where they are.
list_notes() {
    (CDPATH= cd -- "$1/" && find . -name .git -prune -o -type f -print) >"$2" ||
        die "$1 cannot be read; nothing was changed"
    (CDPATH= cd -- "$1/" && find . -name .git -prune -print -o -type l -print) | while IFS= read -r rel; do
        case $rel in
            */.git) say "Not copied, as it belongs to git: ${rel#./}" ;;
            *) say "Not copied, as it is a link: ${rel#./}" ;;
        esac
    done
}

# Appends the lines of $1 that the index $2 lacks.
add_index_lines() {
    {
        LC_ALL=C sed 's/^/S/' "$2"
        echo
        LC_ALL=C sed 's/^/N/' "$1"
        echo
    } | LC_ALL=C awk '{ sub(/\r$/, "") }
        /^S/ { seen[substr($0, 2)] = 1; next }
        /^N./ { line = substr($0, 2); if (!(line in seen)) { print line; seen[line] = 1 } }' >"$work/new"
    [ -s "$work/new" ] || return 0
    # A last line without its end would run into the first one added.
    [ -z "$(tail -c 1 "$2")" ] || echo >>"$2"
    cat "$work/new" >>"$2" || die "could not write $2; the notes folder is as it was"
    say "Added $(($(wc -l <"$work/new"))) line(s) to MEMORY.md."
}

# Copies the notes in $1 into $2 and never overwrites.
merge() {
    machine=$(uname -n | LC_ALL=C tr -c 'A-Za-z0-9_\n-' '-')
    list_notes "$1" "$work/list"
    failed='; the notes folder is as it was'
    while IFS= read -r rel; do
        rel=${rel#./}
        source=$1/$rel
        copy=$2/$rel
        mkdir -p -- "$(dirname -- "$copy")" || die "could not copy $rel$failed"
        if ! there "$copy"; then
            cp -- "$source" "$copy" || die "could not copy $rel$failed"
        elif cmp -s -- "$source" "$copy"; then
            continue
        elif [ "$rel" = MEMORY.md ]; then
            add_index_lines "$source" "$copy"
        else
            name=${rel##*/}
            extension=
            case $name in ?*.*) extension=.${name##*.} ;; esac
            base=${rel%"$extension"}.from-$machine
            other=$base$extension
            n=2
            while there "$2/$other" && ! cmp -s -- "$source" "$2/$other"; do
                other=$base-$n$extension
                n=$((n + 1))
            done
            there "$2/$other" && continue
            cp -- "$source" "$2/$other" || die "could not copy $rel$failed"
            say "Kept this PC's copy of $rel as $other: the store's differs."
        fi
    done <"$work/list"
}

link_notes() { # <store> <name> [<project folder>]
    name=$2
    bad="'$name' cannot be used as a name: use letters, digits, spaces, . _ and -, not starting with a dot and not a name Windows keeps for itself"
    case $name in '' | .* | *[!\ A-Za-z0-9._-]* | *. | *\ ) die "$bad" ;; esac
    stem=${name%%.*}
    while [ "$stem" != "${stem% }" ]; do stem=${stem% }; done
    case $stem in
        [Cc][Oo][Nn] | [Pp][Rr][Nn] | [Aa][Uu][Xx] | [Nn][Uu][Ll] | [Cc][Oo][Mm][0-9] | [Ll][Pp][Tt][0-9]) die "$bad" ;;
    esac
    missing="the store must be the full path of a folder that exists: $1"
    case $1 in /*) ;; *) die "$missing" ;; esac
    real=$(CDPATH= cd -- "$1" 2>/dev/null && pwd -P) || die "$missing"
    store=${1%/}
    target=$store/$name
    memory_folder "$3"

    within="the store must not be inside the project's memory folder"
    inside "$store" "$memory" && die "$within"
    if [ -L "$memory" ]; then
        linked=$(readlink "$memory")
        if [ "$linked" = "$target" ] || [ "$memory" -ef "$target" ]; then
            say "Already linked to $target; nothing was changed."
            return 0
        fi
        die "$memory is already linked to $linked; unlink it first. Nothing was changed"
    fi
    if [ -d "$memory" ]; then
        own=$(CDPATH= cd -- "$memory" && pwd -P)
        inside "$real" "$own" && die "$within"
        inside "$real/$name" "$own" && die "$within"
    elif there "$memory"; then
        die "$memory is a file; nothing was changed"
    fi
    inside "$target" "$memory" && die "$within"
    [ -d "$target" ] || ! there "$target" || die "$target is a file; nothing was changed"

    mkdir -p -- "$target" "$(dirname -- "$memory")" || die "could not make $target; nothing was changed"
    before=
    if [ -d "$memory" ]; then
        merge "$memory" "$target"
        stamp=$memory.before-link-$(date +%Y%m%d-%H%M%S)
        before=$stamp
        n=2
        while there "$before"; do
            before=$stamp-$n
            n=$((n + 1))
        done
        mv -- "$memory" "$before" || die "could not rename $memory; the notes folder is as it was"
    fi
    probe=.rusty-mem-probe-$$
    made=
    if ln -s -- "$target" "$memory" 2>/dev/null && printf '%s' "$probe" >"$target/$probe" &&
        [ -L "$memory" ] && [ "$(cat "$memory/$probe" 2>/dev/null)" = "$probe" ]; then
        made=1
    fi
    rm -f -- "${target:?}/${probe:?}"
    if [ -z "$made" ]; then
        # Removes a link only, never what it leads to.
        [ -L "$memory" ] && rm -f -- "${memory:?}"
        [ -n "$before" ] && mv -- "$before" "$memory"
        die "could not link $memory to $target, so the folder is as it was"
    fi
    say "Linked $memory to $target."
    [ -z "$before" ] || say "The folder that was there is now $before."
}

unlink_notes() { # [<project folder>]
    memory_folder "$1"
    if [ ! -L "$memory" ]; then
        say "$memory is not a link; nothing was changed."
        return 0
    fi
    target=$(readlink "$memory")
    [ -d "$memory/" ] || die "$target cannot be read, so the link was left"
    copy=$memory.unlinking-$$
    old=$memory.old-link-$$
    mkdir -- "$copy" || die "could not make $copy, so the link was left"
    list_notes "$memory" "$work/list"
    while IFS= read -r rel; do
        rel=${rel#./}
        mkdir -p -- "$(dirname -- "$copy/$rel")" && cp -- "$memory/$rel" "$copy/$rel" ||
            die "could not copy $rel, so the link was left"
    done <"$work/list"
    mv -- "$memory" "$old" || die "could not move the link, so it was left"
    if ! mv -- "$copy" "$memory"; then
        mv -- "$old" "$memory"
        die "could not move the copy into place, so the link was left"
    fi
    rm -f -- "${old:?}"
    say "Unlinked $memory; it holds a copy of $target."
}

# git in the store.
in_store() { git -C "$store" -c core.quotepath=false "$@"; }

# The same with the committer set, if the user has not.
as_user() {
    if [ -z "$(in_store config user.email)" ]; then
        set -- -c 'user.email=notes@rusty-mem.invalid' "$@"
    fi
    if [ -z "$(in_store config user.name)" ]; then
        set -- -c 'user.name=Rusty-Mem notes' "$@"
    fi
    in_store "$@"
}

# The line of git's complaint that says most, without any password in an address.
reason() { # <file>
    line=$(grep -E '^(fatal|error):' "$1" | head -n 1)
    [ -n "$line" ] || line=$(grep . "$1" | head -n 1)
    printf '%s' "${line:-git failed}" | sed 's|://[^/@ ]*@|://|g'
}

# Sets `address` to the https address to try without signing in; empty for a folder.
check_address() { # <url>
    address=
    case $1 in
        file://*) ;;
        http://* | https://*)
            address=$(printf '%s' "$1" | sed -E 's#^(https?://)([^/]*@)?#\1#') ;;
        ssh://* | git+ssh://* | ssh+git://*)
            address=https://$(printf '%s' "$1" |
                sed -E 's#^[^:]*://([^/]*@)?(\[[^]]*\]|[^/:]*)(:[0-9]*)?/#\2/#') ;;
        *://* | *::*) die 'origin has an address that cannot be checked for privacy; nothing was pushed' ;;
        [A-Za-z]:* | /* | \\* | .* | '~'*) ;;
        *)
            host=${1%%:*}
            case $host in
                "$1" | */* | *\\*) ;;
                *) address=https://${host##*@}/$(printf '%s' "${1#*:}" | sed 's|^/*||') ;;
            esac ;;
    esac
}

# Stops if anyone could read $1 without signing in.
assert_private() { # <url>
    check_address "$1"
    [ -n "$address" ] || return 0
    empty=$work/check
    # Settings that could supply a password are all left behind; these cannot.
    backend=$(in_store config --get http.sslBackend)
    authority=$(in_store config --get http.sslCAInfo)
    proxy=$(in_store config --get http.proxy)
    (
        unset GIT_CONFIG GIT_CONFIG_PARAMETERS GIT_CONFIG_COUNT GIT_ASKPASS SSH_ASKPASS
        export HOME="$empty" USERPROFILE="$empty" XDG_CONFIG_HOME="$empty"
        export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
        git init --quiet --bare "$empty" || exit 3
        set -- -c credential.helper=
        [ -z "$backend" ] || set -- "$@" -c "http.sslBackend=$backend"
        [ -z "$authority" ] || set -- "$@" -c "http.sslCAInfo=$authority"
        [ -z "$proxy" ] || set -- "$@" -c "http.proxy=$proxy"
        git --git-dir="$empty" "$@" ls-remote "$address"
    ) >/dev/null 2>"$work/err" &&
        die "$address can be read by anyone without signing in, so nothing was pushed; make the repository private"
    if grep -qiE 'could not read (Username|Password)|terminal prompts disabled|Authentication failed|returned error: (401|403|404)|repository .*not found' "$work/err"; then
        return 0
    fi
    if grep -qiE 'resolve host|connect|timed out|too slow' "$work/err"; then
        die "could not reach $address to check that it is private (offline?); nothing was pushed"
    fi
    die "could not check that $address is private, so nothing was pushed: $(reason "$work/err")"
}

# Runs a command that talks to origin, so that it cannot sit waiting for an answer.
remote_git() {
    (
        if [ -z "${GIT_SSH_COMMAND+set}${GIT_SSH+set}" ] && [ -z "$(in_store config core.sshCommand)" ]; then
            export GIT_SSH_COMMAND='ssh -o BatchMode=yes -o ConnectTimeout=10'
        fi
        # A hook has nobody to answer a sign-in window.
        [ -z "$quiet" ] || export GCM_INTERACTIVE=never
        "$@"
    )
}

sync_notes() { # <store>
    command -v git >/dev/null 2>&1 || die 'git was not found'
    unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE
    export GIT_TERMINAL_PROMPT=0 GIT_HTTP_LOW_SPEED_LIMIT=1000 GIT_HTTP_LOW_SPEED_TIME=10 LC_ALL=C
    [ -d "$1" ] || die "there is no folder $1"
    store=$1
    at=$(in_store rev-parse --is-inside-work-tree --show-cdup 2>/dev/null) && [ "$at" = true ] ||
        die "$store is not the top of a git repository"
    gitdir=$(in_store rev-parse --git-dir)
    case $gitdir in /* | [A-Za-z]:*) ;; *) gitdir=$store/$gitdir ;; esac

    lock=$gitdir/rusty-mem-notes.lock
    if [ -n "$(find "$lock" -mmin +10 2>/dev/null)" ]; then
        rm -f -- "${lock:?}"
    fi
    if ! (set -C && : >"$lock") 2>/dev/null; then
        [ -e "$lock" ] && return 0
        die "cannot write to $gitdir"
    fi
    trap 'rm -rf -- "${work:?}" "${lock:?}"' EXIT
    sync_store
}

sync_store() {
    for busy in rebase-merge rebase-apply MERGE_HEAD CHERRY_PICK_HEAD REVERT_HEAD; do
        ! there "$gitdir/$busy" ||
            die "a rebase or merge is in progress in $store; finish it first. Nothing was changed"
    done
    [ -z "$(in_store ls-files -u)" ] || die "there are unresolved conflicts in $store; nothing was changed"
    branch=$(in_store symbolic-ref -q --short HEAD) ||
        die "$store is not on a branch (detached HEAD); nothing was changed"
    in_store remote get-url origin >/dev/null 2>&1 || die "$store has no remote called origin"
    nested=$({
        in_store ls-files -o --exclude-standard | grep '/$'
        in_store ls-files -s | grep '^160000 ' | cut -f 2
    } | head -n 1)
    [ -z "$nested" ] ||
        die "there is another git repository inside the store (${nested%/}); move it out. Nothing was changed"

    in_store add -A >/dev/null 2>"$work/err" || die "could not stage the notes: $(reason "$work/err")"
    if ! in_store diff --cached --quiet; then
        as_user commit --quiet -m "notes: $(uname -n) $(date '+%Y-%m-%d %H:%M')" >/dev/null 2>"$work/err" ||
            die "could not commit the notes: $(reason "$work/err")"
    fi

    # Both, as they may differ.
    {
        in_store remote get-url --all origin
        in_store remote get-url --push --all origin
    } >"$work/urls"
    while IFS= read -r url <&3; do
        assert_private "$url"
    done 3<"$work/urls"

    heads=$(remote_git in_store ls-remote --heads origin "refs/heads/$branch" 2>"$work/err") ||
        die "could not reach origin: $(reason "$work/err")"
    if [ -n "$heads" ]; then
        if ! remote_git as_user pull --quiet --rebase --no-autostash origin "$branch" >/dev/null 2>"$work/err"; then
            if there "$gitdir/rebase-merge" || there "$gitdir/rebase-apply"; then
                files=$(in_store diff --name-only --diff-filter=U | tr '\n' ',' | sed 's/,$//; s/,/, /g')
                in_store rebase --abort >/dev/null 2>&1
                die "conflict in $files; the files are as they were and this PC's changes are committed but not pushed"
            fi
            die "could not pull from origin: $(reason "$work/err")"
        fi
    fi
    # Nothing to push from a repository with no commit.
    if in_store rev-parse -q --verify HEAD >/dev/null; then
        remote_git in_store push --quiet --no-follow-tags -u origin "refs/heads/$branch:refs/heads/$branch" \
            >/dev/null 2>"$work/err" || die "could not push to origin: $(reason "$work/err")"
    fi
    say "Notes synced: $store"
}

main() {
    command=${1-}
    [ $# -eq 0 ] || shift
    if [ "$command" = sync ]; then
        label='Rusty-Mem notes sync: '
        left=$#
        while [ "$left" -gt 0 ]; do
            if [ "$1" = --quiet ]; then quiet=1; else set -- "$@" "$1"; fi
            shift
            left=$((left - 1))
        done
    fi
    case $command:$# in
        link:[23] | unlink:[01] | sync:1) ;;
        *) usage ;;
    esac
    work=$(mktemp -d) || die 'could not make a temporary folder'
    trap 'rm -rf -- "${work:?}"' EXIT
    case $command in
        link) link_notes "$1" "$2" "${3-}" ;;
        unlink) unlink_notes "${1-}" ;;
        sync) sync_notes "$1" ;;
    esac
    exit 0
}

main "$@"
