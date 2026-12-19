#!/bin/sh
# Install a verified norn release for the current user.
#
#   install.sh [--version VERSION] [--bin-dir DIR] [--github-actions]
#       [--replace-unmanaged] [--confirm-downgrade VERSION] [--allow-offline]
#       [--approve-regeneration NAME]...
#
# The one-time installer (docs/install.md). It must come from an
# independently trusted, version-pinned path, such as a tagged checkout of
# this repository, together with `bootstrap-verify.sh` and the `trust/` pins
# beside it. A copy downloaded beside the release it installs proves nothing.
#
# It selects a release (the latest stable, or the exact --version), downloads
# the release's manifest, signature and this platform's archive from the
# release origin, and verifies them with `bootstrap-verify.sh` before anything
# in them is extracted or run. It then checks the archive's entries, extracts
# only the `norn` executable into a private temporary directory and hands over
# to it as `norn install`, which authenticates the release again with its own
# compiled-in roots, checks the installation it inherits, records the change
# and puts the executable in place with a receipt. The remaining options are
# passed to `norn install` unchanged.
#
# It edits no shell file, creates no service and starts no host. Exit status:
# whatever `norn install` exits with, 10 when the release is not verified or
# its archive cannot be listed (a tar without xz support included), 64 on a
# usage error and 1 when a download or another tool fails.
#
# Prerequisites: the bootstrap verifier's (POSIX sh, awk, od, tail, wc,
# OpenSSH 8.1 or newer, sha256sum or shasum), plus curl, tar with xz support,
# uname and mktemp.

set -eu

ORIGIN=https://github.com/dbtlr/norn/releases
MANIFEST=norn-release-manifest

here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)

fail() {
    printf 'install: %s\n' "$*" >&2
    exit 1
}

usage() {
    printf 'install: %s\n' "$*" >&2
    printf 'usage: %s [--version VERSION] [--bin-dir DIR] [--github-actions] [--replace-unmanaged] [--confirm-downgrade VERSION] [--allow-offline] [--approve-regeneration NAME]...\n' "$0" >&2
    exit 64
}

untrusted() {
    printf 'install: refused: %s; nothing was installed\n' "$*" >&2
    exit 10
}

# The options for `norn install`, kept as positional parameters so a path
# with spaces or quotes passes through as one word.
version=''
count=$#
while [ "$count" -gt 0 ]; do
    option=$1
    shift
    count=$((count - 1))
    case $option in
        --version)
            [ "$count" -gt 0 ] || usage "--version needs a value"
            version=$1
            shift
            count=$((count - 1))
            ;;
        --bin-dir | --confirm-downgrade | --approve-regeneration)
            [ "$count" -gt 0 ] || usage "$option needs a value"
            set -- "$@" "$option" "$1"
            shift
            count=$((count - 1))
            ;;
        --github-actions | --replace-unmanaged | --allow-offline)
            set -- "$@" "$option"
            ;;
        *) usage "unknown argument $option" ;;
    esac
done

case $(uname -s) in
    Linux) system=unknown-linux-musl ;;
    Darwin) system=apple-darwin ;;
    *) fail "no release is built for $(uname -s)" ;;
esac
case $(uname -m) in
    x86_64 | amd64) cpu=x86_64 ;;
    aarch64 | arm64) cpu=aarch64 ;;
    *) fail "no release is built for $(uname -m)" ;;
esac
target=$cpu-$system

latest=''
if [ -z "$version" ]; then
    # The origin's latest release is its latest stable one: prereleases,
    # nightlies among them, are never the latest. The version is bound here,
    # before anything is downloaded, and the manifest must name it. This
    # redirect is unsigned: `--latest` tells `norn install` only what was
    # selected, and before it honours a downgrade to it `norn install` asks
    # the origin itself and authenticates the newest stable release's
    # manifest.
    url=$(curl -fsSL -o /dev/null -w '%{url_effective}' "$ORIGIN/latest") ||
        fail "cannot resolve the latest release at $ORIGIN/latest"
    version=${url##*/tag/v}
    [ "$version" != "$url" ] || fail "cannot read a release version from $url"
    latest=--latest
fi
case $version in
    *-nightly.*) class=nightly ;;
    *-* | '') usage "$version is not a stable or nightly release version" ;;
    *) class=stable ;;
esac

work=$(mktemp -d "${TMPDIR:-/tmp}/norn-install.XXXXXX")
trap 'rm -rf "$work"' EXIT
archive=norn-$target.tar.xz
for name in "$MANIFEST" "$MANIFEST.sig" "$archive"; do
    curl -fsSL -o "$work/$name" "$ORIGIN/download/v$version/$name" ||
        fail "cannot download $name of release $version"
done

sh "$here/bootstrap-verify.sh" --class "$class" --version "$version" --target "$target" \
    --manifest "$work/$MANIFEST" --signature "$work/$MANIFEST.sig" \
    --archive "$work/$archive" >&2 ||
    untrusted "the release did not verify"

# Only these entries, each once: regular files, and the completions
# directory. A link, any other name and so any traversal refuse the archive.
# `norn install` holds the same list.
tar -tvJf "$work/$archive" >"$work/listing" || untrusted "the archive does not list"
LC_ALL=C awk '
    BEGIN {
        split("norn LICENSE norn.1 completions/ completions/norn.bash completions/_norn completions/norn.fish", names, " ")
        for (i in names) allowed[names[i]] = 1
    }
    NF == 0 { next }
    {
        name = $NF; kind = substr($0, 1, 1)
        expected = (name ~ /\/$/) ? "d" : "-"
        if (!(name in allowed) || kind != expected) { print "unexpected entry: " $0 > "/dev/stderr"; bad = 1 }
        if (seen[name]++) { print "duplicate entry: " name > "/dev/stderr"; bad = 1 }
    }
    END { if (bad || !seen["norn"]) exit 1 }' "$work/listing" ||
    untrusted "the archive holds entries a release may not"

mkdir "$work/agent"
tar -xJf "$work/$archive" -C "$work/agent" norn || untrusted "the executable does not extract"
[ -f "$work/agent/norn" ] && [ ! -h "$work/agent/norn" ] ||
    untrusted "the archive's norn is not a regular file"
chmod 700 "$work/agent/norn"

status=0
"$work/agent/norn" install --manifest "$work/$MANIFEST" --signature "$work/$MANIFEST.sig" \
    --archive "$work/$archive" --release "$version" --target "$target" $latest "$@" ||
    status=$?
exit "$status"
