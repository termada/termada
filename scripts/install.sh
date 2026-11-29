#!/bin/sh
# Installs the latest Termada release for this machine:
#
#   curl -fsSL https://termada.dev/install.sh | sh
#
# TERMADA_VERSION=v0.2.0 installs that release instead of the latest, and
# TERMADA_INSTALL_DIR (default ~/.local/bin) is where termada goes.
# TERMADA_RELEASE_URL names another folder of release files, such as a
# mirror. The archive must match the release's SHA256SUMS and its binary
# must run here before anything is installed. Later releases come with
# `termada update`, which also checks each one's signature.
set -eu

# Everything runs from main, called on the last line, so a download cut
# short runs nothing.
main() {
    repo=termada/termada
    version=${TERMADA_VERSION:-latest}

    fail() {
        printf 'termada install: %s\n' "$*" >&2
        exit 1
    }

    if [ -n "${TERMADA_INSTALL_DIR:-}" ]; then
        dir=$TERMADA_INSTALL_DIR
    elif [ -n "${HOME:-}" ]; then
        dir=$HOME/.local/bin
    else
        fail "HOME is not set; set TERMADA_INSTALL_DIR to choose an install directory"
    fi

    os=$(uname -s)
    arch=$(uname -m)
    # Detect Rosetta 2 on Apple Silicon so x86_64 shells still install the native arm64 build.
    if [ "$os" = "Darwin" ] && [ "$arch" = "x86_64" ]; then
        if [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = "1" ]; then
            arch=arm64
        fi
    fi

    case "$os $arch" in
    "Linux x86_64") target=x86_64-unknown-linux-musl ;;
    "Linux aarch64" | "Linux arm64") target=aarch64-unknown-linux-musl ;;
    "Darwin x86_64") target=x86_64-apple-darwin ;;
    "Darwin arm64") target=aarch64-apple-darwin ;;
    *) fail "no release is built for $os $arch; build from source: https://github.com/$repo/blob/main/guide/install.md#install-from-source" ;;
    esac

    if [ -n "${TERMADA_RELEASE_URL:-}" ]; then
        base=${TERMADA_RELEASE_URL%/}
    elif [ "$version" = latest ]; then
        base=https://github.com/$repo/releases/latest/download
    else
        base=https://github.com/$repo/releases/download/$version
    fi

    case "$base" in
    https://* | file://*) ;;
    *) fail "$base is not an https:// or file:// address" ;;
    esac

    if command -v curl >/dev/null 2>&1; then
        downloader=curl
    elif command -v wget >/dev/null 2>&1; then
        downloader=wget
    else
        fail "curl or wget is needed"
    fi
    command -v tar >/dev/null 2>&1 || fail "tar is needed"
    if command -v sha256sum >/dev/null 2>&1; then
        digest() { sha256sum "$1" | cut -d' ' -f1; }
    elif command -v shasum >/dev/null 2>&1; then
        digest() { shasum -a 256 "$1" | cut -d' ' -f1; }
    else
        fail "sha256sum or shasum is needed"
    fi

    tmp=$(mktemp -d)
    staged=
    trap 'rm -rf "$tmp" ${staged:+"$staged"}' EXIT
    # Stop on a signal; exiting runs the cleanup above.
    trap 'exit 130' INT
    trap 'exit 143' TERM
    archive=termada-$target.tar.gz
    fetch() {
        url="$base/$1"
        dest="$tmp/$1"
        case "$url" in
        file://*)
            cp "${url#file://}" "$dest" || fail "cannot copy $url"
            ;;
        *)
            if [ "$downloader" = curl ]; then
                curl -fsSL --proto '=https' --proto-redir '=https' -o "$dest" "$url" ||
                    fail "cannot download $url"
            else
                wget -q -O "$dest" "$url" || fail "cannot download $url"
            fi
            ;;
        esac
    }
    fetch "$archive"
    fetch SHA256SUMS

    want=$(awk -v f="$archive" '$2 == f || $2 == "*" f { print $1 }' "$tmp/SHA256SUMS")
    [ -n "$want" ] || fail "SHA256SUMS does not list $archive"
    [ "$(digest "$tmp/$archive")" = "$want" ] ||
        fail "$archive does not match SHA256SUMS; nothing was installed"

    tar -xzf "$tmp/$archive" -C "$tmp" "termada-$target/termada" ||
        fail "$archive has no termada-$target/termada"
    new=$tmp/termada-$target/termada
    chmod 0755 "$new"
    "$new" --version >/dev/null 2>&1 ||
        fail "the downloaded termada does not run on this machine; nothing was installed"

    mkdir -p "$dir"
    # Placed beside the old file and renamed over it, so a running Termada
    # keeps its binary and nothing sees half a file.
    staged="$dir/.termada.install.$$"
    cp "$new" "$staged"
    chmod 0755 "$staged"
    mv -f "$staged" "$dir/termada"
    staged=
    printf 'Installed %s at %s\n' "$("$dir/termada" --version)" "$dir/termada"

    case ":$PATH:" in
    *":$dir:"*) ;;
    *) printf 'Add %s to your PATH to run termada.\n' "$dir" ;;
    esac
    printf 'Run termada to start. If it was running already, termada upgrade moves its daemon onto this binary, keeping every pane.\n'
}

main "$@"
