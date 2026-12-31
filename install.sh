#!/bin/sh
set -eu

REPO_URL=${AGY_SWAP_REPO:-https://github.com/r4nd0mpp/agy-swap.git}
RELEASE_BASE=${AGY_SWAP_RELEASE_URL:-https://github.com/r4nd0mpp/agy-swap/releases/latest/download}
RUSTUP_URL=${AGY_SWAP_RUSTUP_URL:-https://sh.rustup.rs}
INSTALL_DIR=${AGY_SWAP_INSTALL_DIR:-${HOME:-}/.local/bin}

script_dir=
if [ -n "${0-}" ] && [ -f "$0" ]; then
    script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
fi

checkout=
if [ -n "$script_dir" ] && [ -f "$script_dir/Cargo.toml" ] && grep -q '^name = "agyswap"' "$script_dir/Cargo.toml" 2>/dev/null; then
    checkout=$script_dir
fi

detect_target() {
    [ "$(uname -s 2>/dev/null || true)" = "Linux" ] || return 1
    case "$(uname -m 2>/dev/null || true)" in
        x86_64|amd64) printf '%s\n' 'x86_64-unknown-linux-gnu' ;;
        aarch64|arm64) printf '%s\n' 'aarch64-unknown-linux-gnu' ;;
        *) return 1 ;;
    esac
}

# Returns 0 on success, 1 when unavailable (safe to fall back to source),
# or 2 on checksum/integrity failure (must abort).
try_install_prebuilt() {
    target=$(detect_target) || return 1
    command -v curl >/dev/null 2>&1 || return 1
    command -v tar >/dev/null 2>&1 || return 1
    command -v sha256sum >/dev/null 2>&1 || return 1
    [ -n "$INSTALL_DIR" ] || return 1

    tarball="agyswap-$target.tar.gz"
    dl_dir=$(mktemp -d) || return 1
    # Clean up temporary download directory on any return path.
    cleanup_dl() { rm -rf -- "$dl_dir"; }

    printf 'agyswap: downloading prebuilt binary (%s)...\n' "$target"
    if ! curl -fsSL --connect-timeout 10 --max-time 60 -o "$dl_dir/$tarball" "$RELEASE_BASE/$tarball" 2>/dev/null; then
        cleanup_dl
        return 1
    fi
    if ! curl -fsSL --connect-timeout 10 --max-time 30 -o "$dl_dir/SHA256SUMS.txt" "$RELEASE_BASE/SHA256SUMS.txt" 2>/dev/null; then
        cleanup_dl
        return 1
    fi

    expected_line=$(awk -v name="$tarball" 'NF >= 2 && ($2 == name || $2 == "*" name) { print; exit }' "$dl_dir/SHA256SUMS.txt")
    if [ -z "$expected_line" ]; then
        printf 'agyswap: SHA256SUMS.txt is missing an entry for %s.\n' "$tarball" >&2
        cleanup_dl
        return 2
    fi
    printf '%s\n' "$expected_line" > "$dl_dir/expected.sha256"
    if ! (cd "$dl_dir" && sha256sum -c --status expected.sha256); then
        printf 'agyswap: SHA-256 checksum verification failed for %s.\n' "$tarball" >&2
        cleanup_dl
        return 2
    fi

    if ! tar -xzf "$dl_dir/$tarball" -C "$dl_dir" || [ ! -f "$dl_dir/agyswap" ]; then
        printf 'agyswap: failed to extract agyswap from %s.\n' "$tarball" >&2
        cleanup_dl
        return 1
    fi

    mkdir -p -- "$INSTALL_DIR"
    staged=$(mktemp "$INSTALL_DIR/.agyswap.XXXXXX") || {
        cleanup_dl
        return 1
    }
    if ! cp -- "$dl_dir/agyswap" "$staged" || ! chmod 0755 -- "$staged" || ! mv -f -- "$staged" "$INSTALL_DIR/agyswap"; then
        rm -f -- "$staged"
        cleanup_dl
        return 1
    fi

    cleanup_dl
    printf 'agyswap: installed to %s/agyswap\n' "$INSTALL_DIR"
    return 0
}

rustc_meets_msrv() {
    command -v rustc >/dev/null 2>&1 || return 1
    rustc_ver=$(rustc --version 2>/dev/null | awk '{print $2}') || return 1
    major=${rustc_ver%%.*}
    rest=${rustc_ver#*.}
    minor=${rest%%.*}
    case "$major:$minor" in
        *[!0-9:]*) return 1 ;;
    esac
    [ -n "$major" ] && [ -n "$minor" ] || return 1
    [ "$major" -gt 1 ] || { [ "$major" -eq 1 ] && [ "$minor" -ge 89 ]; }
}

ensure_rust_toolchain() {
    cargo_bin="${CARGO_HOME:-${HOME:-}/.cargo}/bin"
    if [ -d "$cargo_bin" ]; then
        case ":$PATH:" in
            *:"$cargo_bin":*) ;;
            *) PATH="$cargo_bin:$PATH"; export PATH ;;
        esac
    fi

    if command -v cargo >/dev/null 2>&1 && rustc_meets_msrv; then
        return 0
    fi

    if command -v rustup >/dev/null 2>&1; then
        printf 'agyswap: updating Rust toolchain to stable via rustup...\n'
        rustup toolchain install stable --profile minimal
        rustup default stable
    else
        if ! command -v curl >/dev/null 2>&1; then
            printf '%s\n' 'agyswap: curl is required to automatically install Rust (https://rustup.rs/).' >&2
            exit 1
        fi
        printf 'agyswap: installing Rust toolchain via rustup...\n'
        if [ -n "${AGY_SWAP_RUSTUP_URL:-}" ]; then
            curl -fsSL "$RUSTUP_URL" | sh -s -- -y --profile minimal --default-toolchain stable
        else
            curl --proto '=https' --tlsv1.2 -fsSL "$RUSTUP_URL" | sh -s -- -y --profile minimal --default-toolchain stable
        fi
        if [ -d "$cargo_bin" ]; then
            case ":$PATH:" in
                *:"$cargo_bin":*) ;;
                *) PATH="$cargo_bin:$PATH"; export PATH ;;
            esac
        fi
    fi

    if ! command -v cargo >/dev/null 2>&1 || ! rustc_meets_msrv; then
        printf '%s\n' 'agyswap: failed to provision Rust 1.89 or newer via rustup.' >&2
        exit 1
    fi
}

install_from_source() {
    ensure_rust_toolchain

    src_dir=$checkout
    clone_tmp=
    if [ -z "$src_dir" ]; then
        if ! command -v git >/dev/null 2>&1; then
            printf '%s\n' 'agyswap: git is required to build from source without a local checkout.' >&2
            exit 1
        fi
        clone_tmp=$(mktemp -d)
        src_dir="$clone_tmp/agy-swap"
        printf 'agyswap: cloning %s...\n' "$REPO_URL"
        if ! git clone --depth 1 --quiet -- "$REPO_URL" "$src_dir"; then
            rm -rf -- "$clone_tmp"
            exit 1
        fi
    fi

    if ! cargo install --locked --path "$src_dir"; then
        [ -n "$clone_tmp" ] && rm -rf -- "$clone_tmp"
        exit 1
    fi
    [ -n "$clone_tmp" ] && rm -rf -- "$clone_tmp"
    installed_dir="${CARGO_HOME:-${HOME:-}/.cargo}/bin"
}

installed_dir=
if [ "${AGY_SWAP_FROM_SOURCE:-0}" != "1" ]; then
    prebuilt_rc=0
    try_install_prebuilt || prebuilt_rc=$?
    if [ "$prebuilt_rc" -eq 0 ]; then
        installed_dir=$INSTALL_DIR
    elif [ "$prebuilt_rc" -eq 2 ]; then
        exit 1
    else
        printf '%s\n' 'agyswap: prebuilt binary unavailable; building from source...'
        install_from_source
    fi
else
    install_from_source
fi

if [ -n "$installed_dir" ] && [ -d "$installed_dir" ]; then
    case ":$PATH:" in
        *:"$installed_dir":*) ;;
        *) PATH="$installed_dir:$PATH"; export PATH ;;
    esac
fi

if ! command -v agyswap >/dev/null 2>&1; then
    printf 'agyswap: add %s to PATH.\n' "${installed_dir:-your bin directory}" >&2
fi

if ! command -v "${AGY_SWAP_BIN-agy}" >/dev/null 2>&1; then
    printf '%s\n' 'agyswap: install Google Antigravity CLI and put agy on PATH (https://antigravity.google/docs/install?tab=cli).' >&2
fi

login_shell=${SHELL:-}
if [ -z "$login_shell" ] && passwd_entry=$(getent passwd "$(id -u)" 2>/dev/null); then
    login_shell=${passwd_entry##*:}
fi

shell_kind=posix
case "${login_shell##*/}" in
    zsh)
        rc_name=.zshrc
        # Load .zshenv and keep its ordinary output out of the resolved path.
        if ! rc_dir=$("$login_shell" -c '\builtin print -r -- "${ZDOTDIR:-${HOME-}}" >&3' 3>&1 >/dev/null); then
            rc_dir=
        fi
        ;;
    bash) rc_dir=${HOME:-}; rc_name=.bashrc ;;
    fish)
        shell_kind=fish
        rc_dir=${XDG_CONFIG_HOME:-${HOME:-}/.config}/fish
        rc_name=config.fish
        ;;
    *)
        printf 'agyswap: plain agy setup supports zsh, bash, and fish. Detected shell: %s\n' "${login_shell:-unknown}" >&2
        exit 0
        ;;
esac

if [ -z "$rc_dir" ]; then
    printf 'agyswap: could not locate %s for plain agy setup.\n' "$rc_name" >&2
    exit 0
fi

path_entry=
if [ "$installed_dir" = "${HOME-}/.local/bin" ]; then
    path_entry='$HOME/.local/bin'
elif [ "$installed_dir" = "${HOME-}/.cargo/bin" ]; then
    path_entry='$HOME/.cargo/bin'
fi

shell_integration() {
    if [ "$shell_kind" = "fish" ]; then
        printf '%s\n' '# >>> agyswap shell integration >>>'
        if [ -n "$path_entry" ]; then
            printf 'if test -d "%s"; and not contains -- "%s" $PATH\n' "$path_entry" "$path_entry"
            printf '    set -gx PATH $PATH "%s"\n' "$path_entry"
            printf '%s\n' 'end'
        fi
        cat <<'EOF'
function agy
    if test (count $argv) -gt 0
        switch "$argv[1]"
            case install update
                command agy $argv
                return $status
        end
    end
    set -l agyswap_bin (command -s agyswap 2>/dev/null)
    if test -x "$agyswap_bin"; and not test -d "$agyswap_bin"
        command "$agyswap_bin" shell-launch -- $argv
    else
        command agy $argv
    end
end
# <<< agyswap shell integration <<<
EOF
        return
    fi

    printf '%s\n' '# >>> agyswap shell integration >>>'
    if [ -n "$path_entry" ]; then
        printf 'case ":$PATH:" in\n'
        printf '    *:"%s":*) ;;\n' "$path_entry"
        printf '    *) [ -d "%s" ] && export PATH="$PATH:%s" ;;\n' "$path_entry" "$path_entry"
        printf 'esac\n'
    fi
    cat <<'EOF'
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
        mkdir -p -- "${1%/*}" || exit 1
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
