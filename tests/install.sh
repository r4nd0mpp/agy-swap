#!/bin/sh
set -eu

checkout=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' 0
trap 'exit 1' HUP INT TERM
unset BASH_ENV ENV ZDOTDIR

mkdir "$scratch/bin"
export PATH="$scratch/bin:$PATH"
cat > "$scratch/bin/cargo" <<'EOF'
#!/bin/sh
exit 0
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

    sh "$checkout/install.sh" > /dev/null
    [ "$(tail -n 1 -- "$rc")" = "$end" ]
    cp "$scratch/prefix" "$rc"
    sh "$checkout/install.sh" > /dev/null
    check_launch
    cp "$rc" "$scratch/installed"
    sh "$checkout/install.sh" > /dev/null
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
    sh "$checkout/install.sh" > /dev/null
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
    sh "$checkout/install.sh" > /dev/null
    cmp "$scratch/installed" "$target"

    for markers in "$start" "$end
$start" "$start
$start
$end"; do
        printf '%s\n' "$markers" > "$target"
        cp "$target" "$scratch/invalid"
        sh "$checkout/install.sh" > /dev/null 2> "$scratch/installer-errors"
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
    sh "$checkout/install.sh" > /dev/null 2> "$scratch/installer-errors"
grep -q 'could not configure plain agy' "$scratch/installer-errors"
{ cat "$scratch/old"; printf '%s\n' '# concurrent edit'; } | cmp "$target" -

cp "$scratch/old" "$target"
PATH="$scratch/racing:$PATH" AGYSWAP_TEST_RETARGET="$rc" AGYSWAP_TEST_LINK="./$target_name" \
    sh "$checkout/install.sh" > /dev/null 2> "$scratch/installer-errors"
grep -q 'could not configure plain agy' "$scratch/installer-errors"
[ "$(readlink -n -- "$rc" && printf .)" = "./$target_name." ]
cmp "$scratch/old" "$target"
cmp "$scratch/old" "$rc"
