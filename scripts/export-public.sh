#!/bin/bash
# Copy a source tree into a clone of the public repository, after privacy checks.
# Never commits, pushes, tags or publishes. Review the result with git diff in the clone.
set -euo pipefail

fail() { printf 'export: %s\n' "$*" >&2; exit 1; }
usage() { echo 'Usage: scripts/export-public.sh PUBLIC_CLONE [REF]   (REF defaults to origin/main)' >&2; exit 2; }

[[ $# -ge 1 && $# -le 2 ]] || usage
DEST="$1"
REF="${2:-origin/main}"
[[ "$REF" != -* ]] || fail "invalid ref: $REF"

# Resolve DEST before changing to ROOT so relative destination paths work from any cwd.
[[ -d "$DEST/.git" ]] || fail "$DEST is not the top of a git clone"
DEST="$(cd "$DEST" && pwd -P)"

ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
cd "$ROOT"

git rev-parse --verify --quiet "$REF^{commit}" >/dev/null || fail "unknown ref: $REF"
[[ "$DEST" != "$ROOT" ]] || fail 'the destination must be a separate clone'
src_common="$(cd "$(git rev-parse --git-common-dir)" && pwd -P)"
dst_common="$(cd "$DEST" && cd "$(git rev-parse --git-common-dir)" && pwd -P)"
[[ "$dst_common" != "$src_common" ]] || fail 'the destination must be a separate clone'
[[ -z "$(git -C "$DEST" status --porcelain)" ]] || fail "$DEST has uncommitted changes; commit or discard them first"

# The destination must be a clone of the repository Cargo.toml names, so a wrong path
# cannot have its tracked files replaced.
want="$(git show "$REF:Cargo.toml" | sed -n 's|^repository = "https://github.com/\([^"]*\)"|\1|p' | head -1)"
[[ -n "$want" ]] || fail "cannot read the repository from Cargo.toml at $REF"
origin="$(git -C "$DEST" remote get-url origin 2>/dev/null || true)"
origin="${origin%.git}"
case "$origin" in
    "git@github.com:$want" | "https://github.com/$want" | "ssh://git@github.com/$want") ;;
    *) fail "$DEST is not a clone of github.com/$want (origin: ${origin:-none})" ;;
esac

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/procwho-export.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT
# git archive honors export-ignore in .gitattributes (for example .ledger/).
git archive --format=tar "$REF" | tar -x -C "$STAGE"

# Privacy checks run on the staged tree, before anything reaches the clone.
problems=0
report() { printf 'export: %s\n' "$*" >&2; problems=$((problems + 1)); }

[[ ! -e "$STAGE/.ledger" && ! -L "$STAGE/.ledger" ]] || report '.ledger/ would be exported; add it to export-ignore'

# grep does not follow symlinks, so a link target could carry a path past the checks below.
while IFS= read -r -d '' link; do
    target="$(readlink "$link")"
    case "$target" in
        /* | .. | ../* | */../* | */..) report "symlink points outside the tree: ${link#$STAGE/} -> $target" ;;
    esac
done < <(find "$STAGE" -type l -print0)

# Home paths other than the synthetic users the tests and docs use (user, u, a).
if paths="$(grep -rIoh -E '/Users/[A-Za-z0-9._-]+' "$STAGE" | sort -u | grep -v -x -E '/Users/(user|u|a)')"; then
    report "unexpected home paths: $(echo "$paths" | tr '\n' ' ')"
fi
# This machine's home directory and git emails (a GitHub noreply address is public anyway).
needles=()
if [[ -n "${HOME:-}" && "$HOME" != "/" ]]; then needles+=("$HOME"); fi
while IFS= read -r email; do
    if [[ -n "$email" && "$email" != *noreply* ]]; then needles+=("$email"); fi
done < <(git config --get-all user.email 2>/dev/null | sort -u)
for needle in ${needles[@]+"${needles[@]}"}; do
    if hits="$(grep -rIl -F -i -- "$needle" "$STAGE")"; then
        report "files contain this machine's account details: $(echo "${hits//$STAGE\//}" | tr '\n' ' ')"
    fi
done

if command -v gitleaks >/dev/null; then
    # Scan from inside the tree: the allowlist in .gitleaks.toml matches repo-relative paths.
    (cd "$STAGE" && gitleaks dir . --config .gitleaks.toml --no-banner --redact --log-level error) \
        || report 'gitleaks found possible secrets'
else
    report 'gitleaks is not installed; install it so the secret scan can run'
fi

# Refuse before touching DEST if any exported path collides with an untracked/ignored path there.
while IFS= read -r -d '' other; do
    p="${other%/}"
    if [[ -e "$STAGE/$p" || -L "$STAGE/$p" ]]; then
        report "destination has untracked/ignored path that collides with export: $p"
        continue
    fi
    a="$p"
    while [[ "$a" == */* ]]; do
        a="${a%/*}"
        if [[ ( -e "$STAGE/$a" || -L "$STAGE/$a" ) && ( ! -d "$STAGE/$a" || -L "$STAGE/$a" ) ]]; then
            report "destination has untracked/ignored path under exported file: $p (collides with $a)"
            break
        fi
    done
done < <(git -C "$DEST" ls-files --others --directory -z)

[[ $problems -eq 0 ]] || fail "$problems check(s) failed; nothing was copied to $DEST"

# Replace the clone's tracked files with the staged tree; untracked build output stays.
# Remove directories that become empty so directory-to-file changes do not block the copy.
git -C "$DEST" ls-files -z | (cd "$DEST" && xargs -0 rm -f --)
git -C "$DEST" ls-files -z | (
    cd "$DEST"
    while IFS= read -r -d '' f; do
        while [[ "$f" == */* ]]; do
            f="${f%/*}"
            rmdir -- "$f" 2>/dev/null || break
        done
    done
)
if ! cp -pPR "$STAGE/." "$DEST/"; then
    git -C "$DEST" clean -fd >/dev/null 2>&1 || true
    git -C "$DEST" checkout -- . >/dev/null 2>&1 || true
    fail "copy failed; restored $DEST to its clean state"
fi

printf 'Exported %s (%s) to %s. Nothing was committed or pushed.\n' \
    "$REF" "$(git rev-parse --short "$REF")" "$DEST"
git -C "$DEST" status --short
