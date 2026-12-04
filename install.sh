#!/bin/sh
set -eu

checkout=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)

if ! cargo --version >/dev/null 2>&1; then
    printf '%s\n' 'agyswap: usable Cargo is required. Install Rust 1.89 or newer and put cargo on PATH (https://rustup.rs/).' >&2
    exit 1
fi

cargo install --locked --path "$checkout"

if ! command -v agyswap >/dev/null 2>&1; then
    printf '%s\n' 'agyswap: add the bin directory shown by Cargo above to PATH.' >&2
fi

if ! command -v "${AGY_SWAP_BIN-agy}" >/dev/null 2>&1; then
    printf '%s\n' 'agyswap: install Google Antigravity CLI and put agy on PATH (https://antigravity.google/docs/install?tab=cli).' >&2
fi

login_shell=${SHELL:-}
if [ -z "$login_shell" ] && passwd_entry=$(getent passwd "$(id -u)" 2>/dev/null); then
    login_shell=${passwd_entry##*:}
fi

case "${login_shell##*/}" in
    zsh)
        rc_name=.zshrc
        # Load .zshenv and keep its ordinary output out of the resolved path.
        if ! rc_dir=$("$login_shell" -c '\builtin print -r -- "${ZDOTDIR:-${HOME-}}" >&3' 3>&1 >/dev/null); then
            rc_dir=
        fi
        ;;
    bash) rc_dir=${HOME:-}; rc_name=.bashrc ;;
    *)
        printf 'agyswap: plain agy setup supports zsh and bash. Detected shell: %s\n' "${login_shell:-unknown}" >&2
        exit 0
        ;;
esac

if [ -z "$rc_dir" ]; then
    printf 'agyswap: could not locate %s for plain agy setup.\n' "$rc_name" >&2
    exit 0
fi

shell_integration() {
    cat <<'EOF'
# >>> agyswap shell integration >>>
\builtin unalias 'agy' 2>/dev/null || :
function agy {
    case "${1-}" in
        install|update) command agy "$@"; return ;;
    esac
    local agyswap_bin
    if [ -n "${ZSH_VERSION-}" ]; then
        agyswap_bin=$(builtin whence -p 'agyswap') || agyswap_bin=
    else
        agyswap_bin=$(builtin type -P 'agyswap') || agyswap_bin=
    fi
    if [ -x "$agyswap_bin" ] && [ ! -d "$agyswap_bin" ]; then
        command -- "$agyswap_bin" shell-launch -- "$@"
    else
        command agy "$@"
    fi
}
# <<< agyswap shell integration <<<
EOF
}

resolve_shell_rc() {
    # Keep trailing newlines in the path through command substitution.
    readlink -fn -- "$1" && printf .
}

enable_shell_integration() (
    if [ ! -e "$1" ] && [ ! -L "$1" ]; then
        set -C
        shell_integration > "$1"
        exit
    fi

    rc_id=$(stat -c '%d:%i' -- "$1") || exit 1
    resolved=$(resolve_shell_rc "$1") || exit 1
    target=${resolved%.}
    [ -f "$target" ] || exit 1
    target_id=$(stat -c '%d:%i' -- "$target") || exit 1
    scratch=$(mktemp -d -- "${target%/*}/.agyswap.XXXXXX") || exit 1
    snapshot=$scratch/original
    replacement=$scratch/replacement
    trap 'rm -f -- "$snapshot" "$replacement"; rmdir -- "$scratch"' 0
    trap 'exit 1' HUP INT TERM
    cat -- "$target" > "$snapshot" || exit 1

    rc_markers=$(awk '
        $0 == "# >>> agyswap shell integration >>>" { opens++; opening = NR }
        $0 == "# <<< agyswap shell integration <<<" { closes++; closing = NR }
        END {
            if (!opens && !closes) print "absent"
            else if (opens == 1 && closes == 1 && opening < closing) print opening ":" closing
            else print "invalid"
        }
    ' < "$snapshot") || exit 1
    case "$rc_markers" in
        invalid) exit 2 ;;
        absent) cat -- "$snapshot" > "$replacement" || exit 1 ;;
        *:*)
            opening=${rc_markers%:*}
            closing=${rc_markers#*:}
            {
                head -n "$((opening - 1))" -- "$snapshot" &&
                    tail -n "+$((closing + 1))" -- "$snapshot"
            } > "$replacement" || exit 1
            ;;
    esac
    if [ -n "$(tail -c 1 -- "$replacement")" ]; then
        printf '\n' >> "$replacement" || exit 1
    fi
    shell_integration >> "$replacement" || exit 1
    if cmp -s -- "$snapshot" "$replacement"; then
        exit 0
    fi

    # Some cp implementations preserve ACLs only when xattrs are requested.
    (exec cp --attributes-only --preserve=mode,ownership,xattr -- "$target" "$replacement") || exit 1
    target_attributes=$(stat -c '%u:%g:%a' -- "$target") || exit 1
    [ "$(stat -c '%u:%g:%a' -- "$replacement")" = "$target_attributes" ] &&
        [ "$(resolve_shell_rc "$1")" = "$resolved" ] &&
        [ "$(stat -c '%d:%i' -- "$1")" = "$rc_id" ] &&
        [ "$(stat -c '%d:%i' -- "$target")" = "$target_id" ] &&
        cmp -s -- "$snapshot" "$target" &&
        mv -fT -- "$replacement" "$target"
)

shell_rc=$rc_dir/$rc_name
if enable_shell_integration "$shell_rc"; then
    printf 'agyswap: reopen your interactive shell once to load plain agy from %s.\n' "$shell_rc"
elif [ "$?" -eq 2 ]; then
    printf 'agyswap: incomplete or misordered shell integration markers in %s. Remove the existing integration block and rerun the installer.\n' "$shell_rc" >&2
else
    printf 'agyswap: could not configure plain agy in %s.\n' "$shell_rc" >&2
fi
