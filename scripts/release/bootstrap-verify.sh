#!/bin/sh
# Verify a downloaded norn release before anything in it is extracted or run.
#
#   bootstrap-verify.sh --class stable|nightly --version VERSION --target TRIPLE \
#       --manifest FILE --signature FILE --archive FILE
#
# This is the bootstrap reading of the signed release manifest (format 1,
# docs/release.md). It trusts only the keys pinned in the `trust/` directory
# beside this script, never a key that arrives with the release, and it has
# no option that names another key. It checks, in order:
#
#   1. the SSH signature over the exact manifest bytes, with `ssh-keygen -Y
#      verify`, against the allowed signers pinned for the requested class
#      and the pinned revocation list, and its SHA-512 message hash;
#   2. every manifest line against the canonical format and the expected
#      product, origin, repository, class, version and target, and the
#      version against the release grammar for its class;
#   3. the archive's byte length and SHA-256 digest.
#
# It reads the archive's bytes and nothing else: it extracts nothing and runs
# nothing from the release. Exit status 0 means verified, 2 means refused,
# 64 means a usage error. crates/norn-trust holds the same format and policy,
# and its tests hold the two verifiers to the same verdict.
#
# Prerequisites: a POSIX sh, awk, od, tail, wc, OpenSSH 8.1 or newer for
# `ssh-keygen -Y verify`, and `sha256sum` (Linux) or `shasum -a 256` (macOS).

set -eu

NAMESPACE=norn-release-manifest
PRODUCT=norn
ORIGIN=https://github.com/dbtlr/norn/releases
REPOSITORY_ID=1314137500
LEGACY_REPOSITORY_ID=1242282804
TARGETS="aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl"

here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
trust="$here/trust"

refuse() {
    printf 'bootstrap-verify: refused: %s\n' "$*" >&2
    exit 2
}

usage() {
    printf 'bootstrap-verify: %s\n' "$*" >&2
    printf 'usage: %s --class stable|nightly --version VERSION --target TRIPLE --manifest FILE --signature FILE --archive FILE\n' "$0" >&2
    exit 64
}

class='' version='' target='' manifest='' signature='' archive=''
while [ $# -gt 0 ]; do
    [ $# -ge 2 ] || usage "$1 needs a value"
    case $1 in
        --class) class=$2 ;;
        --version) version=$2 ;;
        --target) target=$2 ;;
        --manifest) manifest=$2 ;;
        --signature) signature=$2 ;;
        --archive) archive=$2 ;;
        *) usage "unknown argument $1" ;;
    esac
    shift 2
done
for name in class version target manifest signature archive; do
    eval "value=\$$name"
    [ -n "$value" ] || usage "--$name is required"
done
case $class in stable | nightly) ;; *) usage "--class must be stable or nightly" ;; esac
case " $TARGETS " in *" $target "*) ;; *) usage "unknown target $target" ;; esac
for file in "$manifest" "$signature" "$archive"; do
    [ -f "$file" ] || usage "$file is not a file"
done

# The key lines of a pinned file: comments and blank lines are not keys.
keys() {
    [ -f "$1" ] || return 0
    awk '!/^[ \t]*(#|$)/' "$1"
}

# Each pinned key's base64 blob, one per line.
blobs() {
    keys "$1" | awk '{ for (i = 1; i < NF; i++) if ($i == "ssh-ed25519") { print $(i + 1); break } }'
}

# 1. The signature, under the requested class's pinned roots.
signers="$trust/$class.allowed_signers"
revoked="$trust/revoked_keys"
if [ -z "$(keys "$signers")" ]; then
    refuse "no production trust root is pinned for $class releases"
fi
shared=$(blobs "$trust/stable.allowed_signers" | while read -r blob; do
    blobs "$trust/nightly.allowed_signers" | grep -Fx -- "$blob" || true
done)
[ -z "$shared" ] || refuse "a trust root is pinned for both stable and nightly"

set -- -Y verify -f "$signers" -I "norn-$class" -n "$NAMESPACE" -s "$signature"
if [ -n "$(keys "$revoked")" ]; then
    set -- "$@" -r "$revoked"
fi
ssh-keygen "$@" <"$manifest" >/dev/null 2>&1 ||
    refuse "the signature is not a valid $class signature from a pinned, unrevoked key"

# `ssh-keygen -Y verify` accepts either message hash; the policy is SHA-512.
# Decode the armor in awk, so no base64 tool is needed, and read the SSHSIG
# hash field: after the magic and version come four strings, the key, the
# namespace, the reserved field and the hash algorithm.
hash=$(LC_ALL=C awk '
    function u32(at) { return ((b[at] * 256 + b[at + 1]) * 256 + b[at + 2]) * 256 + b[at + 3] }
    BEGIN {
        alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
        for (i = 0; i < 64; i++) value[substr(alphabet, i + 1, 1)] = i
        # 2 ^ bits for the bits left over, without `^`: a BusyBox awk built
        # without math support has none.
        scale[0] = 1; scale[2] = 4; scale[4] = 16
    }
    /^-----END SSH SIGNATURE-----$/ { body = 0 }
    body { armor = armor $0 }
    /^-----BEGIN SSH SIGNATURE-----$/ { body = 1 }
    END {
        n = 0; bits = 0; acc = 0
        for (i = 1; i <= length(armor); i++) {
            c = substr(armor, i, 1)
            if (!(c in value)) continue
            acc = acc * 64 + value[c]; bits += 6
            if (bits >= 8) { bits -= 8; b[n++] = int(acc / scale[bits]); acc %= scale[bits] }
        }
        at = 10
        for (field = 0; field < 3; field++) at += 4 + u32(at)
        for (i = at + 4; i < at + 4 + u32(at) && i < n; i++) printf "%c", b[i]
    }' "$signature")
[ "$hash" = sha512 ] || refuse "the signature does not use the SHA-512 message hash"

# 2. The fields. The manifest is canonical: ASCII, LF line ends with a final
# one, and exactly these thirteen lines in this order. The bytes are counted
# with tr, not awk: an awk may split records at a NUL and never see it.
[ "$(LC_ALL=C tr -d '\n\t -~' <"$manifest" | wc -c | tr -d ' ')" = 0 ] ||
    refuse "the manifest is not ASCII text with line-feed line ends"
[ "$(tail -c 1 "$manifest" | od -An -c | tr -d ' ')" = '\n' ] ||
    refuse "the manifest does not end with a line feed"

record=$(LC_ALL=C awk \
    -v class="$class" -v version="$version" -v target="$target" \
    -v product="$PRODUCT" -v origin="$ORIGIN" -v repository="$REPOSITORY_ID" \
    -v legacy="$LEGACY_REPOSITORY_ID" -v targets="$TARGETS" '
    function fail(why) { print why > "/dev/stderr"; failed = 1; exit 2 }
    BEGIN {
        split(targets, t, " ")
        expect[1] = "norn-release-manifest 1"
        expect[2] = "product " product
        expect[3] = "origin " origin
        expect[5] = "class " class
        expect[6] = "version " version
        expect[7] = "tag v" version
    }
    NR == 4 && $0 == "repository-id " legacy { fail("the manifest names the legacy repository") }
    NR == 4 && $0 != "repository-id " repository { fail("wrong repository: " $0) }
    NR in expect && $0 != expect[NR] { fail("line " NR " is " $0 ", expected " expect[NR]) }
    NR == 8 {
        if ($0 !~ /^source [0-9a-f]+$/ || length($2) != 40) fail("bad source line")
        source = $2
    }
    NR == 9 && $0 != "build " version "+" substr(source, 1, 8) { fail("bad build line") }
    NR >= 10 && NR <= 13 {
        name = "norn-" t[NR - 9] ".tar.xz"
        if (NF != 4 || $1 != "archive" || $2 != name) fail("line " NR " is not the " name " record")
        # A length is a positive decimal that fits in 64 bits, as norn-trust parses it.
        if ($3 !~ /^[1-9][0-9]*$/ || length($3) > 20 || (length($3) == 20 && $3 "" > "18446744073709551615")) fail("bad length in " $0)
        if ($4 !~ /^[0-9a-f]+$/ || length($4) != 64) fail("bad record " $0)
        if ($0 != $1 " " $2 " " $3 " " $4) fail("bad spacing in " $0)
        if (t[NR - 9] == target) found = $3 " " $4
    }
    NR > 13 { fail("unexpected line " NR) }
    END {
        if (failed) exit 2
        if (NR != 13) fail("the manifest has " NR " lines, expected 13")
        print found
    }' "$manifest") || refuse "the manifest does not match the expected release"

# The version's grammar, as crates/norn-trust/src/version.rs parses it:
# MAJOR.MINOR.PATCH[-PRE], no build metadata, numbers without leading zeroes
# that fit in 64 bits, and non-empty prerelease identifiers. The class decides
# the rest: a nightly is a -nightly. prerelease, a stable release has none.
LC_ALL=C awk '
    function number(p) {
        return p ~ /^(0|[1-9][0-9]*)$/ && (length(p) < 20 || (length(p) == 20 && p "" <= "18446744073709551615"))
    }
    BEGIN {
        version = ARGV[1]; class = ARGV[2]; core = version; pre = ""
        dash = index(version, "-")
        if (dash) { core = substr(version, 1, dash - 1); pre = substr(version, dash + 1) }
        if (split(core, c, "[.]") != 3) exit 1
        for (k = 1; k <= 3; k++) if (!number(c[k])) exit 1
        n = split(pre, p, "[.]")
        if (dash && n == 0) exit 1
        for (k = 1; k <= n; k++) {
            if (p[k] !~ /^[0-9A-Za-z-]+$/) exit 1
            if (p[k] ~ /^[0-9]+$/ && !number(p[k])) exit 1
        }
        if (class == "stable") exit dash ? 1 : 0
        exit (n >= 2 && p[1] == "nightly") ? 0 : 1
    }' "$version" "$class" || refuse "$version is not a $class release version"

# 3. The archive bytes.
expected_length=${record% *}
expected_digest=${record#* }
length=$(wc -c <"$archive" | tr -d ' ')
[ "$length" = "$expected_length" ] ||
    refuse "the archive is $length bytes, the manifest records $expected_length"
if command -v sha256sum >/dev/null 2>&1; then
    digest=$(sha256sum <"$archive")
elif command -v shasum >/dev/null 2>&1; then
    digest=$(shasum -a 256 <"$archive")
else
    refuse "neither sha256sum nor shasum is available"
fi
[ "${digest%% *}" = "$expected_digest" ] || refuse "the archive digest does not match"

printf 'bootstrap-verify: verified %s %s for %s\n' "$class" "$version" "$target"
