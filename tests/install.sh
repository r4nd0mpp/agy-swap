#!/bin/sh
set -eu

checkout=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' 0
trap 'exit 1' HUP INT TERM
unset BASH_ENV ENV ZDOTDIR XDG_CONFIG_HOME

mkdir "$scratch/bin"
export PATH="$scratch/bin:$PATH"
cat > "$scratch/bin/cargo" <<'EOF'
#!/bin/sh
exit 0
EOF
cat > "$scratch/bin/rustc" <<'EOF'
#!/bin/sh
printf 'rustc 1.89.0 (2025-08-07)\n'
EOF
cat > "$scratch/bin/agy" <<'EOF'
#!/bin/sh
printf 'native %s\n' "$*"
EOF
cat > "$scratch/bin/agyswap" <<'EOF'
#!/bin/sh
printf 'managed %s\n' "$*"
EOF
chmod +x "$scratch/bin/"*

cat > "$scratch/prefix" <<'EOF'
alias agy='printf "shadow\n"'
alias unrelated='printf "unrelated\n"'
EOF
cat > "$scratch/suffix" <<'EOF'
alias agy='printf "late shadow\n"'
EOF
printf 'export AGYSWAP_SCRATCH=kept' >> "$scratch/suffix"
cat "$scratch/prefix" "$scratch/suffix" > "$scratch/unmanaged"
cat > "$scratch/expected" <<'EOF'
managed shell-launch -- chat
native direct
native install
native update
unrelated
EOF

check_launch() {
    if [ "$name" = bash ]; then
        "$SHELL" --noprofile --rcfile "$rc" -ic "$launch"
    else
        "$SHELL" -ic "$launch"
    fi > "$scratch/actual" 2> "$scratch/startup-errors" || {
        cat "$scratch/startup-errors" >&2
        return 1
    }
    diff -u "$scratch/expected" "$scratch/actual"
}

launch='agy chat; command agy direct; agy install; agy update; unrelated'
start='# >>> agyswap shell integration >>>'
end='# <<< agyswap shell integration <<<'

for name in bash zsh; do
    export SHELL="$(command -v "$name")"
    export HOME="$scratch/$name home"
    mkdir "$HOME"
    case "$name" in
        bash) rc=$HOME/.bashrc ;;
        zsh)
            mkdir "$HOME/zdot"
            printf '%s\n' 'export ZDOTDIR="$HOME/zdot"' > "$HOME/.zshenv"
            rc=$HOME/zdot/.zshrc
            ;;
    esac

    AGY_SWAP_FROM_SOURCE=1 sh "$checkout/install.sh" > /dev/null
    [ "$(tail -n 1 -- "$rc")" = "$end" ]
    cp "$scratch/prefix" "$rc"
    AGY_SWAP_FROM_SOURCE=1 sh "$checkout/install.sh" > /dev/null
    check_launch
    cp "$rc" "$scratch/installed"
    AGY_SWAP_FROM_SOURCE=1 sh "$checkout/install.sh" > /dev/null
    cmp "$scratch/installed" "$rc"

    rm -- "$rc"
    target_name='shared config
'
    ln -s -- "$target_name" "$rc"
    target="${rc%/*}/$target_name"
    {
        cat "$scratch/prefix"
        printf '%s\n' "$start" 'function agy { command agy "$@"; }' "$end"
        cat "$scratch/suffix"
    } > "$target"
    chmod 640 "$target"
    link_id=$(stat -c '%d:%i' -- "$rc")
    if command -v getfacl >/dev/null && command -v setfacl >/dev/null; then
        setfacl -m u:12345:r-- -- "$target"
        getfacl -cpn -- "$target" > "$scratch/acl"
    fi
    attributes=$(stat -c '%u:%g:%a' -- "$target")
    AGY_SWAP_FROM_SOURCE=1 sh "$checkout/install.sh" > /dev/null
    check_launch
    [ "$(readlink -n -- "$rc" && printf .)" = "$target_name." ]
    [ "$(stat -c '%d:%i' -- "$rc")" = "$link_id" ]
    [ "$(stat -c '%u:%g:%a' -- "$target")" = "$attributes" ]
    if [ -f "$scratch/acl" ]; then
        getfacl -cpn -- "$target" | cmp "$scratch/acl" -
        rm -- "$scratch/acl"
    fi
    [ "$(grep -Fxc -- "$start" "$target")" = 1 ]
    [ "$(grep -Fxc -- "$end" "$target")" = 1 ]
    head -c "$(wc -c < "$scratch/unmanaged")" -- "$target" | cmp "$scratch/unmanaged" -
    [ "$(tail -n 1 -- "$target")" = "$end" ]
    cp "$target" "$scratch/installed"
    AGY_SWAP_FROM_SOURCE=1 sh "$checkout/install.sh" > /dev/null
    cmp "$scratch/installed" "$target"

    for markers in "$start" "$end
$start" "$start
$start
$end"; do
        printf '%s\n' "$markers" > "$target"
        cp "$target" "$scratch/invalid"
        AGY_SWAP_FROM_SOURCE=1 sh "$checkout/install.sh" > /dev/null 2> "$scratch/installer-errors"
        grep -q 'incomplete or misordered shell integration markers' "$scratch/installer-errors"
        cmp "$scratch/invalid" "$target"
    done
done

# Change the live rc at the last step before the installer checks its snapshot.
mkdir "$scratch/racing"
AGYSWAP_TEST_CP=$(bash -c 'builtin type -P cp')
export AGYSWAP_TEST_CP
cat > "$scratch/racing/cp" <<'EOF'
#!/bin/sh
set -eu
"$AGYSWAP_TEST_CP" "$@"
if [ -n "${AGYSWAP_TEST_RETARGET-}" ]; then
    mv -- "$AGYSWAP_TEST_RETARGET" "$AGYSWAP_TEST_RETARGET.old"
    ln -s -- "$AGYSWAP_TEST_LINK" "$AGYSWAP_TEST_RETARGET"
else
    printf '%s\n' '# concurrent edit' >> "$AGYSWAP_TEST_EDIT"
fi
EOF
chmod +x "$scratch/racing/cp"
printf '%s\n' "$start" 'function agy { command agy "$@"; }' "$end" > "$scratch/old"
cp "$scratch/old" "$target"
PATH="$scratch/racing:$PATH" AGYSWAP_TEST_EDIT="$target" AGYSWAP_TEST_RETARGET= \
    AGY_SWAP_FROM_SOURCE=1 sh "$checkout/install.sh" > /dev/null 2> "$scratch/installer-errors"
grep -q 'could not configure plain agy' "$scratch/installer-errors"
{ cat "$scratch/old"; printf '%s\n' '# concurrent edit'; } | cmp "$target" -

cp "$scratch/old" "$target"
PATH="$scratch/racing:$PATH" AGYSWAP_TEST_RETARGET="$rc" AGYSWAP_TEST_LINK="./$target_name" \
    AGY_SWAP_FROM_SOURCE=1 sh "$checkout/install.sh" > /dev/null 2> "$scratch/installer-errors"
grep -q 'could not configure plain agy' "$scratch/installer-errors"
[ "$(readlink -n -- "$rc" && printf .)" = "./$target_name." ]
cmp "$scratch/old" "$target"
cmp "$scratch/old" "$rc"

# Test prebuilt binary download, checksum verification, and piped execution.
if command -v curl >/dev/null 2>&1 && command -v tar >/dev/null 2>&1 && command -v sha256sum >/dev/null 2>&1; then
    case "$(uname -m)" in
        x86_64|amd64) test_target=x86_64-unknown-linux-gnu ;;
        aarch64|arm64) test_target=aarch64-unknown-linux-gnu ;;
        *) test_target= ;;
    esac
    if [ -n "$test_target" ]; then
        mkdir -p "$scratch/release/payload" "$scratch/prebuilt-home"
        cat > "$scratch/release/payload/agyswap" <<'EOF'
#!/bin/sh
printf 'prebuilt-ok %s\n' "$*"
EOF
        chmod +x "$scratch/release/payload/agyswap"
        tar -C "$scratch/release/payload" -czf "$scratch/release/agyswap-$test_target.tar.gz" agyswap
        (cd "$scratch/release" && sha256sum "agyswap-$test_target.tar.gz" > SHA256SUMS.txt)

        # Piped stdin install without Cargo/Rust on PATH.
        HOME="$scratch/prebuilt-home" \
        SHELL="$(command -v bash)" \
        AGY_SWAP_RELEASE_URL="file://$scratch/release" \
        AGY_SWAP_INSTALL_DIR="$scratch/prebuilt-home/.local/bin" \
        PATH="/usr/bin:/bin" \
            sh < "$checkout/install.sh" > /dev/null
        [ -x "$scratch/prebuilt-home/.local/bin/agyswap" ]
        [ "$("$scratch/prebuilt-home/.local/bin/agyswap" test)" = "prebuilt-ok test" ]
        grep -q '\$HOME/.local/bin' "$scratch/prebuilt-home/.bashrc"

        # Tampered checksum must fail and not install.
        printf '0000000000000000000000000000000000000000000000000000000000000000  agyswap-%s.tar.gz\n' "$test_target" > "$scratch/release/SHA256SUMS.txt"
        if HOME="$scratch/prebuilt-home" \
           SHELL="$(command -v bash)" \
           AGY_SWAP_RELEASE_URL="file://$scratch/release" \
           AGY_SWAP_INSTALL_DIR="$scratch/tampered-bin" \
           PATH="/usr/bin:/bin" \
               sh "$checkout/install.sh" > /dev/null 2> "$scratch/tampered-err"; then
            printf 'expected checksum mismatch to fail\n' >&2
            exit 1
        fi
        grep -q 'SHA-256 checksum verification failed' "$scratch/tampered-err"
        [ ! -e "$scratch/tampered-bin/agyswap" ]
    fi
fi

# Test automatic rustup provisioning when building from source without cargo/rustc.
if command -v curl >/dev/null 2>&1; then
    mkdir -p "$scratch/rustup-home" "$scratch/no-rust-bin"
    for tool in sh awk cat cp chmod cmp dirname grep head id ln mkdir mktemp mv printf readlink rm rmdir stat tail tr uname wc curl; do
        if tool_path=$(command -v "$tool" 2>/dev/null); then
            ln -sf "$tool_path" "$scratch/no-rust-bin/$tool"
        fi
    done
    cat > "$scratch/mock-rustup.sh" <<'EOF'
#!/bin/sh
set -eu
mkdir -p "$HOME/.cargo/bin"
cat > "$HOME/.cargo/bin/rustc" <<'INNER'
#!/bin/sh
printf 'rustc 1.89.0 (mock)\n'
INNER
cat > "$HOME/.cargo/bin/cargo" <<'INNER'
#!/bin/sh
printf 'cargo-installed %s\n' "$*" > "$HOME/.cargo/install-called"
INNER
chmod +x "$HOME/.cargo/bin/rustc" "$HOME/.cargo/bin/cargo"
EOF
    HOME="$scratch/rustup-home" \
    SHELL="$(command -v bash)" \
    AGY_SWAP_FROM_SOURCE=1 \
    AGY_SWAP_RUSTUP_URL="file://$scratch/mock-rustup.sh" \
    PATH="$scratch/no-rust-bin" \
        sh "$checkout/install.sh" > /dev/null
    grep -q 'cargo-installed install --locked --path' "$scratch/rustup-home/.cargo/install-called"
fi

# Test fish shell integration when fish is available.
if command -v fish >/dev/null 2>&1; then
    fish_home="$scratch/fish home"
    mkdir -p "$fish_home"
    HOME="$fish_home" \
    SHELL="$(command -v fish)" \
    AGY_SWAP_FROM_SOURCE=1 \
        sh "$checkout/install.sh" > /dev/null
    fish_rc="$fish_home/.config/fish/config.fish"
    [ -f "$fish_rc" ]
    [ "$(tail -n 1 -- "$fish_rc")" = "$end" ]
    HOME="$fish_home" fish -c 'source "$HOME/.config/fish/config.fish"; agy chat; command agy direct; agy install; agy update' > "$scratch/fish-actual"
    cat > "$scratch/fish-expected" <<'EOF'
managed shell-launch -- chat
native direct
native install
native update
EOF
    diff -u "$scratch/fish-expected" "$scratch/fish-actual"
fi
