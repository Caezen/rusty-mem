#!/bin/sh
# Keeps a project's Claude Code notes somewhere other than this computer's default folder,
# on macOS and Linux. Claude Code runs it; notes.ps1 does the same on Windows. Needs only
# git, and only for sync.
#
#   notes.sh link <store> <name> [<project folder>]   the notes now live in <store>/<name>
#   notes.sh unlink [<project folder>]                back to a folder of this computer's own
#   notes.sh sync <store> [--quiet]                   share a store that is a git repository
#
# Only notes (*.md) are copied and shared, and nothing of yours is overwritten or deleted.
# --quiet is for a Claude Code hook.
#
# long-file: ok - it is downloaded and run as one file, so it cannot be split, and packing
# the privacy and clearing-up code tighter would make it harder to check.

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
        case $rel in
            *.[mM][dD]) ;;
            *)
                say "Left in the kept folder, as it is not a note: $rel"
                continue ;;
        esac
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
    had=$(($(find "$target/" -type f -name '*.[mM][dD]' ! -name MEMORY.md | wc -l)))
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
    [ "$had" -eq 0 ] || say "$target already had $had notes; this project now shares them."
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
        case $rel in *.[mM][dD]) ;; *) continue ;; esac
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

# git in the store. With --quiet, nothing may open a window to ask for a password.
in_store() { git -C "$store" -c core.quotepath=false ${quiet:+-c core.askPass=} "$@"; }

# The line of git's complaint that says most, without any password in an address.
reason() { # <file>
    line=$(grep -E '^(fatal|error):' "$1" | head -n 1)
    [ -n "$line" ] || line=$(grep . "$1" | head -n 1)
    printf '%s' "${line:-git failed}" | sed 's|://[^/@ ]*@|://|g'
}

# The value of a setting, from those read at the start.
setting() { sed -n "s/^$1 //p" "$work/config" | tail -n 1; }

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

# Goes on only if the server asks anyone who is not signed in to do so.
assert_private() { # <url>
    check_address "$1"
    [ -n "$address" ] || return 0
    empty=$work/check
    # Settings that could supply a password are all left behind; these cannot.
    backend=$(setting http.sslbackend)
    authority=$(setting http.sslcainfo)
    proxy=$(setting http.proxy)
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
    # Only the same server asking for a sign-in counts, not one it sends us on to.
    server=${address#*://}
    server=${server%%/*}
    asked=$(sed -nE "s#.*(could not read (Username|Password) for|Authentication failed for) '[a-z]+://([^/@']*@)?([^/']+).*#\4#p" \
        "$work/err" | head -n 1)
    [ "$asked" != "$server" ] || return 0
    if grep -qiE 'resolve host|(failed|not|n.t) connect|timed out|too slow' "$work/err"; then
        die "could not reach $address to check that it is private (offline?); nothing was pushed"
    fi
    die "could not confirm that $address is private, so nothing was pushed: $(reason "$work/err")"
}

# The names in a commit's tree; none for no commit.
names() { [ -z "$1" ] || in_store ls-tree -r --name-only "$1"; }

# Refuses names that would be one file on Windows or macOS and two elsewhere.
assert_case() { # <file of paths>
    clash=$(awk '{
        n = split($0, part, "/")
        name = ""
        for (i = 1; i <= n; i++) {
            name = name (i > 1 ? "/" : "") part[i]
            low = tolower(name)
            if ((low in seen) && seen[low] != name) { print seen[low] ", " name; exit }
            seen[low] = name
        }
    }' "$1")
    [ -z "$clash" ] || die "these names differ only in case: $clash; rename one. Nothing was pushed"
}

# Removes the worktree a merge is made in. It is ours alone and holds nothing of the user's.
remove_merge() {
    [ ! -L "$aside" ] || die "$aside is a link; remove it. Nothing was changed"
    in_store worktree remove --force --force "$aside" >/dev/null 2>&1
    if [ -d "$aside" ]; then
        rm -rf -- "${aside:?}"
        in_store worktree remove --force --force "$aside" >/dev/null 2>&1
    fi
}

# A fast-forward that was killed can leave a note cut short, which must not be taken for the
# user's own change. Only a file that is the start of what was being written is written again.
repair_notes() {
    [ -f "$marker" ] || return 0
    read -r target rest <"$marker"
    case $target in *[!0-9a-f]*) target= ;; esac
    if [ -n "$target" ] && in_store cat-file -e "$target^{commit}" 2>/dev/null; then
        at=$(in_store rev-parse -q --verify HEAD)
        if [ -z "$at" ] || ! in_store merge-base --is-ancestor "$target" "$at"; then
            if [ -n "$at" ]; then
                in_store diff --name-only --no-renames "$at" "$target"
            else
                names "$target"
            fi >"$work/cut"
            while IFS= read -r path <&3; do
                case $path in *.[mM][dD]) ;; *) continue ;; esac
                file=$store/$path
                [ -f "$file" ] && [ ! -L "$file" ] || continue
                in_store cat-file --filters "$target:$path" >"$work/want" 2>/dev/null || continue
                size=$(($(wc -c <"$file")))
                [ "$size" -lt "$(($(wc -c <"$work/want")))" ] || continue
                [ "$size" -eq 0 ] || head -c "$size" "$work/want" | cmp -s - "$file" || continue
                if [ -n "$at" ] && in_store cat-file --filters "$at:$path" >"$work/had" 2>/dev/null; then
                    ! cmp -s "$work/had" "$file" || continue
                fi
                cp -- "$work/want" "$file.tmp-$$" && mv -f -- "$file.tmp-$$" "$file" ||
                    die "could not write $path again"
            done 3<"$work/cut"
        fi
    fi
    rm -f -- "${marker:?}"
}

# Merges $2 into $1 away from the notes and sets `merged` to the commit that results. The
# rest are settings for the committer.
merge_aside() { # <ours> <theirs> [<setting>...]
    aside=$gitdir/rusty-mem-merge
    remove_merge
    ours=$1 theirs=$2
    shift 2
    in_store -c core.hooksPath=/dev/null worktree add --quiet --detach "$aside" "$ours" >/dev/null 2>"$work/err" ||
        die "could not merge origin's changes: $(reason "$work/err")"
    set -- -C "$aside" -c core.quotepath=false -c core.hooksPath=/dev/null -c rerere.enabled=false ${quiet:+-c core.askPass=} "$@"
    merged= files=
    if git "$@" merge --quiet --no-ff --allow-unrelated-histories --no-gpg-sign --no-verify-signatures \
        -m 'notes: merge' "$theirs" >/dev/null 2>"$work/err"; then
        merged=$(git "$@" rev-parse HEAD)
    else
        files=$(git "$@" diff --name-only --diff-filter=U | tr '\n' ',' | sed 's/,$//; s/,/, /g')
    fi
    remove_merge
    [ -z "$files" ] ||
        die "conflict in $files; the files are as they were and this PC's changes are committed but not pushed"
    [ -n "$merged" ] || die "could not merge origin's changes: $(reason "$work/err")"
}

# A process and all that it started, as ids.
family() { # <id>
    ps -A -o pid= -o ppid= 2>/dev/null | awk -v top="$1" '{ parent[$1] = $2 }
        END { for (id in parent) { a = id; while (a != top && (a in parent) && a > 1) a = parent[a]
            if (a == top) print id } }'
}

sync_notes() { # <store>
    command -v git >/dev/null 2>&1 || die 'git was not found'
    unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE
    export GIT_TERMINAL_PROMPT=0 GIT_HTTP_LOW_SPEED_LIMIT=1000 GIT_HTTP_LOW_SPEED_TIME=10 LC_ALL=C
    limit=120
    if [ -n "$quiet" ]; then
        limit=25
        # A hook has nobody to answer, so no window may open.
        unset GIT_ASKPASS SSH_ASKPASS
        export SSH_ASKPASS_REQUIRE=never GCM_INTERACTIVE=never
    fi
    [ -d "$1" ] || die "there is no folder $1"
    case $1 in /* | [A-Za-z]:*) store=$1 ;; *) store=$(pwd)/$1 ;; esac
    at=$(in_store rev-parse --is-inside-work-tree --git-dir --show-cdup 2>/dev/null) &&
        { read -r inside && read -r gitdir && read -r up || [ -z "$up" ]; } <<END
$at
END
    [ "${inside-}" = true ] && [ -z "${up-}" ] || die "$store is not the top of a git repository"
    case $gitdir in /* | [A-Za-z]:*) ;; *) gitdir=$store/$gitdir ;; esac

    # One at a time. The lock names its process, so that one left behind is not waited for.
    lock=$gitdir/rusty-mem-notes.lock
    if [ -f "$lock" ]; then
        owner=$(cat "$lock" 2>/dev/null)
        if { [ -n "$owner" ] && ! kill -0 "$owner" 2>/dev/null; } || [ -n "$(find "$lock" -mmin +10 2>/dev/null)" ]; then
            rm -f -- "${lock:?}"
        fi
    fi
    if ! (set -C && echo "$$" >"$lock") 2>/dev/null; then
        [ -e "$lock" ] || die "cannot write to $gitdir"
        [ -n "$quiet" ] && return 0
        die 'another sync is running'
    fi
    trap 'rm -rf -- "${work:?}" "${lock:?}"' EXIT

    # macOS has no `timeout`: a second process stops this one and all it started. Three
    # seconds are kept back to clear up in.
    (sync_store) &
    worker=$!
    (
        trap 'kill "$nap"; exit' TERM
        sleep $((limit - 3)) &
        nap=$!
        wait "$nap" || exit
        : >"$work/late"
        # Asked first, so that git can take its own lock files away.
        all="$(family "$worker") $worker"
        kill $all
        sleep 1
        kill -9 $all
    ) >/dev/null 2>&1 &
    watch=$!
    wait "$worker" 2>/dev/null
    result=$?
    if [ -e "$work/late" ]; then
        wait "$watch" 2>/dev/null
        die "gave up after $limit seconds; it will try again next time"
    fi
    kill "$watch" 2>/dev/null
    exit "$result"
}

# Uses `store` and `gitdir` from sync_notes.
sync_store() {
    for busy in rebase-merge rebase-apply MERGE_HEAD CHERRY_PICK_HEAD REVERT_HEAD; do
        ! there "$gitdir/$busy" ||
            die "a rebase or merge is in progress in $store; finish it first. Nothing was changed"
    done
    # A git that was stopped leaves this behind. A newer one may still be at work.
    index=$gitdir/index.lock
    if [ -f "$index" ]; then
        [ -n "$(find "$index" -mmin +10 2>/dev/null)" ] ||
            die "$index is there: another git may be at work, or one was stopped. It is removed once 10 minutes old; nothing was changed"
        rm -f -- "${index:?}"
    fi
    marker=$gitdir/rusty-mem-notes.forward
    repair_notes
    in_store config --get-regexp \
        '^(user\.name|user\.email|core\.sshcommand|http\.sslbackend|http\.sslcainfo|http\.proxy|remote\.origin\.url)$' \
        >"$work/config"
    in_store status --porcelain=v2 --branch --no-renames --untracked-files=all >"$work/status" 2>"$work/err" ||
        die "could not read the store: $(reason "$work/err")"
    # `add` are to be staged, `notes` committed; `staged` is set if the user has staged
    # another file.
    : >"$work/add" >"$work/notes"
    add= notes= staged= branch= head=
    while IFS= read -r line <&3; do
        new=
        case $line in
            '# branch.head '*) branch=${line#\# branch.head } && continue ;;
            '# branch.oid (initial)') continue ;;
            '# branch.oid '*) head=${line#\# branch.oid } && continue ;;
            '#'*) continue ;;
            'u '*) die "there are unresolved conflicts in $store; nothing was changed" ;;
            '? '*) new=1 path=${line#??} changed=. ;;
            *)
                changed=${line#???}
                changed=${changed%"${changed#?}"}
                path=$line
                for field in 1 2 3 4 5 6 7 8; do path=${path#* }; done ;;
        esac
        case $path in
            */) die "there is another git repository inside the store (${path%/}); move it out. Nothing was changed" ;;
            '"'*) die "a file name cannot be handled: $path" ;;
        esac
        ours=
        case $path in *.[mM][dD] | .gitattributes | */.gitattributes) [ -L "$store/$path" ] || ours=1 ;; esac
        if [ -n "$ours" ]; then
            notes=1
            printf '%s\0' "$path" >>"$work/notes"
            if [ -n "$new" ] || [ "$changed" != . ]; then
                add=1
                printf '%s\0' "$path" >>"$work/add"
            fi
        elif [ -z "$new" ]; then
            case $line in '1 .'*) ;; *) staged=1 ;; esac
        fi
    done 3<"$work/status"
    [ "$branch" != '(detached)' ] || die "$store is not on a branch (detached HEAD); nothing was changed"
    [ -n "$(setting remote.origin.url)" ] || die "$store has no remote called origin"

    if [ -z "${GIT_SSH_COMMAND+set}${GIT_SSH+set}" ] && [ -z "$(setting core.sshcommand)" ]; then
        export GIT_SSH_COMMAND='ssh -o BatchMode=yes -o ConnectTimeout=10'
    fi
    [ -n "$(setting user.name)" ] || set -- -c 'user.name=Rusty-Mem notes'
    [ -n "$(setting user.email)" ] || set -- "$@" -c 'user.email=notes@rusty-mem.invalid'
    if [ -n "$notes" ]; then
        if [ -n "$add" ]; then
            in_store --literal-pathspecs add -A --pathspec-from-file="$work/add" --pathspec-file-nul \
                >/dev/null 2>"$work/err" || die "could not stage the notes: $(reason "$work/err")"
        fi
        message="notes: $(uname -n) $(date '+%Y-%m-%d %H:%M')"
        # Only the notes, if need be, so that whatever else is staged stays staged.
        only=
        [ -z "$staged" ] || only="--pathspec-from-file=$work/notes"
        in_store "$@" --literal-pathspecs commit --quiet -m "$message" \
            ${only:+"$only" --pathspec-file-nul} >"$work/err" 2>&1 ||
            grep -qE 'nothing to commit|no changes added' "$work/err" ||
            die "could not commit the notes: $(reason "$work/err")"
        head=$(in_store rev-parse -q --verify HEAD)
    fi

    # One fetch tells all: what is there, or that there is no such branch yet.
    theirs=
    if in_store fetch --quiet --no-tags origin "+refs/heads/$branch:refs/remotes/origin/$branch" 2>"$work/err"; then
        read -r theirs rest <"$gitdir/FETCH_HEAD"
    else
        grep -q "couldn't find remote ref" "$work/err" || die "could not reach origin: $(reason "$work/err")"
    fi
    if [ "$theirs" = "$head" ]; then
        say "Notes synced: $store"
        return 0
    fi

    base=
    [ -z "$head" ] || [ -z "$theirs" ] || base=$(in_store merge-base "$head" "$theirs")
    ahead= behind=
    [ -z "$head" ] || [ "$head" = "$base" ] || ahead=1
    [ -z "$theirs" ] || [ "$theirs" = "$base" ] || behind=1
    # What the notes will be called afterwards: every name at either tip, less those that one
    # side has since renamed or deleted. Older commits do not count.
    names "$head" >"$work/ours"
    names "$theirs" >"$work/theirs"
    names "$base" >"$work/base"
    grep -Fxf "$work/theirs" "$work/ours" >"$work/kept"
    grep -Fxvf "$work/kept" "$work/base" >"$work/gone"
    cat "$work/ours" "$work/theirs" | grep -Fxvf "$work/gone" >"$work/names"
    assert_case "$work/names"

    if [ -n "$behind" ]; then
        next=$theirs
        if [ -n "$ahead" ]; then
            merge_aside "$head" "$theirs" "$@"
            next=$merged
        fi
        # git itself refuses to overwrite a file changed since the commit, if no setting of the
        # user's tells it otherwise. With no commit yet, it would still take an ignored file.
        refused="could not bring in origin's changes without overwriting a file here; nothing was pushed and it will try again next time"
        if [ -z "$head" ]; then
            while IFS= read -r path <&3; do
                ! there "$store/$path" || die "$refused"
            done 3<"$work/theirs"
        fi
        echo "$next" >"$marker"
        if ! in_store merge --quiet --ff-only --no-squash --no-autostash --no-overwrite-ignore \
            --no-verify-signatures "$next" >/dev/null 2>"$work/err"; then
            # Kept when git failed otherwise, as it may have stopped part way.
            ! grep -q 'would be overwritten' "$work/err" || rm -f -- "${marker:?}"
            [ -n "$quiet" ] || refused="$refused: $(reason "$work/err")"
            die "$refused"
        fi
        rm -f -- "${marker:?}"
    fi
    if [ -n "$ahead" ]; then
        # Both, as they may differ.
        {
            in_store remote get-url --all origin
            in_store remote get-url --push --all origin
        } >"$work/urls"
        while IFS= read -r url <&3; do
            assert_private "$url"
        done 3<"$work/urls"
        in_store push --quiet --no-follow-tags -u origin "refs/heads/$branch:refs/heads/$branch" \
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
