#!/bin/sh
# Installs Rusty-Mem on macOS and Linux: downloads the release for this system, checks it
# against the published checksum and runs `rusty-mem install`.
#
#   curl -fsSL https://github.com/Caezen/rusty-mem/releases/latest/download/install.sh | sh
#
# RUSTY_MEM_VERSION picks a release other than the latest, such as v0.1.0.
# RUSTY_MEM_BASE_URL takes the releases from another place, for tests.
# Nothing runs until the last line, so a download that is cut off does nothing.

die() {
    printf 'rusty-mem: %s\n' "$1" >&2
    exit 1
}

# HTTPS, or for tests a server on this PC, when the address given was one.
allowed() { # <address>
    case $1 in
        https://*) return 0 ;;
        http://127.0.0.1:* | http://localhost:*)
            port=${1#http://*:}
            port=${port%%/*}
            # Digits only: `http://localhost:1@example.com/` is another computer.
            case $port in '' | *[!0-9]*) return 1 ;; esac
            [ "$scheme" = http ] ;;
        *) return 1 ;;
    esac
}

# `wget` follows a redirect wherever it leads, so it is told not to and each one is checked.
follow() { # <file>
    address="$from/$1"
    hops=0
    until LC_ALL=C wget -S --max-redirect=0 -O "$dir/$1" "$address" 2>"$dir/headers"; do
        next=$(awk '$1 == "Location:" { sub(/\r$/, "", $2); print $2; exit }' "$dir/headers")
        hops=$((hops + 1))
        if [ -z "$next" ] || [ "$hops" -gt 10 ]; then
            die "could not download $from/$1; nothing was changed"
        fi
        case $next in
            /*)
                host=${address#*://}
                next="${address%%://*}://${host%%/*}$next" ;;
        esac
        allowed "$next" ||
            die "the download was sent on to an address that is not https; nothing was changed"
        address=$next
    done
}

fetch() { # <file>: from the release into the temporary folder
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --proto-redir "=$scheme" -o "$dir/$1" "$from/$1" 2>/dev/null
    # Not wget2, which has the option too but takes a refused redirect as success.
    elif wget --version 2>/dev/null | grep -q '^GNU Wget 1\.'; then
        follow "$1"
    else
        # A `wget` that cannot be told not to follow, such as BusyBox's, would also follow a
        # redirect away from HTTPS. The checksum comes the same way, so it would not notice.
        wget -q -O "$dir/$1" "$from/$1" 2>/dev/null
    fi || die "could not download $from/$1; nothing was changed"
}

main() {
    set -eu
    repo=https://github.com/Caezen/rusty-mem
    help="$repo#if-something-goes-wrong"

    system="$(uname -s) $(uname -m)"
    case $system in
        'Linux x86_64' | 'Linux amd64') asset=linux-x64 ;;
        'Darwin arm64') asset=macos-arm64 ;;
        'Darwin x86_64') asset=macos-x64 ;;
        MINGW* | MSYS* | CYGWIN*)
            die "on Windows, run install.ps1 in PowerShell instead; nothing was changed" ;;
        *) die "there is no download for $system; see $repo#build-from-source" ;;
    esac

    path=latest/download
    if [ -n "${RUSTY_MEM_VERSION:-}" ]; then
        version=${RUSTY_MEM_VERSION#v}
        case $version in
            '' | [!0-9]* | *[!0-9A-Za-z.-]*)
                die "RUSTY_MEM_VERSION is not a version such as v0.1.0; nothing was changed" ;;
        esac
        path="download/v$version"
    fi
    base=${RUSTY_MEM_BASE_URL:-$repo/releases}
    case $base in
        http://*) scheme=http ;;
        *) scheme=https ;;
    esac
    allowed "$base" || die "RUSTY_MEM_BASE_URL must be an https address; nothing was changed"
    from="$base/$path"

    command -v curl >/dev/null 2>&1 || command -v wget >/dev/null 2>&1 ||
        die "curl or wget is needed; nothing was changed"
    if command -v sha256sum >/dev/null 2>&1; then
        hash=sha256sum
    elif command -v shasum >/dev/null 2>&1; then
        hash='shasum -a 256'
    else
        die "sha256sum or shasum is needed; nothing was changed"
    fi

    dir=$(mktemp -d "${TMPDIR:-/tmp}/rusty-mem.XXXXXX") || die "no temporary folder could be made"
    trap 'rm -rf "$dir"' EXIT
    trap 'exit 1' HUP INT TERM

    name="rusty-mem-$asset.tar.gz"
    fetch "$name"
    fetch SHA256SUMS
    want=$(awk -v n="$name" '$2 == n || $2 == "*" n { print $1; exit }' "$dir/SHA256SUMS")
    [ -n "$want" ] || die "SHA256SUMS does not list $name; nothing was changed"
    got=$($hash <"$dir/$name" | awk '{ print $1 }')
    [ "$got" = "$want" ] || die "the download does not match its checksum; nothing was changed"

    mkdir "$dir/unpacked"
    tar -xzf - -C "$dir/unpacked" <"$dir/$name" 2>/dev/null ||
        die "the download could not be unpacked; nothing was changed"
    program="$dir/unpacked/rusty-mem"
    [ -f "$program" ] || die "there is no rusty-mem program in the download; nothing was changed"
    chmod +x "$program"

    status=0
    # Not the script's own input, which may be the rest of the script.
    "$program" install </dev/null 2>"$dir/errors" || status=$?
    case $status in
        0) cat "$dir/errors" >&2 ;;
        126 | 127) die "the program could not be run; see $help" ;;
        *)
            cat "$dir/errors" >&2
            die "install did not finish; see the messages above" ;;
    esac
}

main "$@"
