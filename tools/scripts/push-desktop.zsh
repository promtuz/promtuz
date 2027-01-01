#!/usr/bin/env zsh
# Pushes a desktop version to our own server, where the app finds it by itself.
#
#   push-desktop.zsh               build this version, sign it and offer it to those who get versions early
#   push-desktop.zsh --everyone    offer everyone what was offered early, the same file
#   push-desktop.zsh --no-publish  build and sign into target/push, upload nothing
#
# The version is the one in Cargo.toml. PZ_VAULT, PZ_UPDATE_URL, PZ_PUBLISH_HOST and PZ_PUBLISH_ROOT override
# defaults. PZ_UPDATE_KEY names a plain signing key instead of the vault's, for trying it out.

set -euo pipefail

REPO="$(git -C "${0:A:h}" rev-parse --show-toplevel)"
VAULT="${PZ_VAULT:-$HOME/.promtuz-vault}"
BASE_URL="${PZ_UPDATE_URL:-https://apt.promtuz.dev}/desktop"
PUBLISH_HOST="${PZ_PUBLISH_HOST:-promtuz@apt.promtuz.dev}"
ROOT="${PZ_PUBLISH_ROOT:-/var/www/apt}/desktop"
OUT="$REPO/target/push"

_ok()  { print -r -- "✓ $*" }
_die() { print -r -- "✗ $*" >&2; exit 1 }
# Nothing where the server has nothing. Any other trouble with it ends this.
_live() {
    local answer code
    answer="$(curl -sS -m 20 -w '\n%{http_code}' "$BASE_URL/$1/$SYSTEM")" || _die "the server can't be reached"
    code="${answer##*$'\n'}"
    case "$code" in
        200) print -r -- "${answer%$'\n'*}" ;;
        404) ;;
        *) _die "the server answered $code" ;;
    esac
}
_version() { sed -n 4p }

[[ "$(uname -s)" == Darwin ]] || _die "only the Mac app updates itself so far"
SYSTEM="macos-$(uname -m | sed s/arm64/aarch64/)"

case "${1-}" in
    --everyone)
        early="$(_live early)"
        [[ -n "$early" ]] || _die "nothing was offered early for $SYSTEM"
        printf 'Offer %s to everyone on %s? [y/N] ' "$(print -r -- "$early" | _version)" "$SYSTEM" >&2
        read -r reply; [[ "$reply" == [yY]* ]] || _die "aborted"
        ssh "$PUBLISH_HOST" "mkdir -p '$ROOT/everyone' && cp '$ROOT/early/$SYSTEM' '$ROOT/everyone/.$SYSTEM' && mv '$ROOT/everyone/.$SYSTEM' '$ROOT/everyone/$SYSTEM'"
        [[ "$(_live everyone)" == "$early" ]] || _die "the server doesn't show it"
        _ok "everyone gets $(print -r -- "$early" | _version)"
        exit 0 ;;
    ""|--no-publish) ;;
    *) sed -n '2,10s/^# \{0,1\}//p' "${0:A}"; exit 1 ;;
esac

for tool in openssl xxd; do command -v $tool >/dev/null || _die "missing '$tool'"; done
VERSION="$(cd "$REPO/desktop" && cargo pkgid -p desktop | sed 's/.*[#@]//')"
[[ "$(head -2 "$REPO/desktop/whats-new.md")" == "# $VERSION"$'\n- '* ]] || _die "say what $VERSION changes, at the top of desktop/whats-new.md"
autoload -Uz is-at-least
if [[ "${1-}" != --no-publish ]]; then
    for channel in early everyone; do
        live="$(_live $channel)"; live="$(print -r -- "$live" | _version)"
        [[ -z "$live" ]] || ! is-at-least "$VERSION" "$live" || _die "$live is out already ($channel): raise the version in Cargo.toml above it"
    done
    [[ -z "$(git -C "$REPO" status --porcelain)" ]] || _die "commit first, so that $VERSION can be built again"
fi

SCRATCH="$(mktemp -d)"
trap 'rm -rf "$SCRATCH"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
# Asked for first, so that the build can be left alone.
if [[ -n "${PZ_UPDATE_KEY-}" ]]; then
    cp "$PZ_UPDATE_KEY" "$SCRATCH/key"
else
    age -d -o "$SCRATCH/identity" "$VAULT/identity.age"
    age -d -i "$SCRATCH/identity" -o "$SCRATCH/key" "$VAULT/update-manifest.key.age"
    rm "$SCRATCH/identity"
    { printf '302a300506032b6570032100'; cat "$VAULT/update-manifest.pub" } | xxd -r -p > "$SCRATCH/pub"
    openssl pkey -in "$SCRATCH/key" -pubout -outform DER | cmp -s - "$SCRATCH/pub" || _die "the vault's two halves of the key don't match"
fi

archive="$REPO/$(sh "$REPO/desktop/pkg/bundle-mac.sh" --update | tail -1)"
name="${archive:t}"
rm -rf "$OUT"; mkdir -p "$OUT/files" "$OUT/early"
mv "$archive" "$OUT/files/"
# libcore/src/api/update.rs reads it.
print -rl -- "promtuz desktop update" "$SYSTEM" "$VERSION" "$name" \
    "$(shasum -a 256 "$OUT/files/$name" | cut -d' ' -f1)" "$(stat -f %z "$OUT/files/$name")" > "$SCRATCH/signed"
openssl pkeyutl -sign -inkey "$SCRATCH/key" -rawin -in "$SCRATCH/signed" -out "$SCRATCH/signature"
{ xxd -p -c 64 "$SCRATCH/signature"; cat "$SCRATCH/signed" } > "$OUT/early/$SYSTEM"
_ok "$name, $(( $(stat -f %z "$OUT/files/$name") / 1000000 )) MB, signed"
[[ "${1-}" != --no-publish ]] || { _ok "in target/push, nothing published"; exit 0 }

ssh "$PUBLISH_HOST" "mkdir -p '$ROOT/files' '$ROOT/early'"
rsync -q "$OUT/files/$name" "$PUBLISH_HOST:$ROOT/files/"
# Last, and whole at once: it is what the app acts on.
rsync -q "$OUT/early/$SYSTEM" "$PUBLISH_HOST:$ROOT/early/$SYSTEM"
curl -fsS -m 300 "$BASE_URL/files/$name" | cmp -s - "$OUT/files/$name" || _die "the server's file differs from ours"
[[ "$(_live early)" == "$(cat "$OUT/early/$SYSTEM")" ]] || _die "the server doesn't show it"
_ok "$VERSION is out early. Everyone: ${0:t} --everyone"
