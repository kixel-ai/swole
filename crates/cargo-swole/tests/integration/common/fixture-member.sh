#!/bin/sh
# Compiles a fixture's own crate with the remaps fixture-cargo.sh kept from Cargo.
set -efu
crate= extra= out=
prev=
for arg do
    case "$prev $arg" in
        "--crate-name "*) crate=$arg ;;
        "--out-dir "*) out=$arg ;;
        "-C extra-filename="*) extra=${arg#extra-filename=} ;;
    esac
    prev=$arg
done
# Cargo also asks the compiler about itself, which builds nothing.
if [ -n "$out" ]; then
    # Two tests building one package at once would replace each other's executables.
    owner=$out/$crate$extra.owner
    if [ -f "$owner" ]; then
        run=''
        test=''
        { read -r run test <"$owner"; } 2>/dev/null || :
        if [ -n "$run" ] && [ -n "$test" ] && [ "$run" = "$FIXTURE_RUN" ] && [ "$test" != "$FIXTURE_TEST" ]; then
            echo "error: $test and $FIXTURE_TEST both build $CARGO_PKG_NAME: name each test's packages apart" >&2
            exit 1
        fi
    fi
    tmp=$owner.$$
    if printf '%s %s\n' "$FIXTURE_RUN" "$FIXTURE_TEST" >"$tmp" && mv -f -- "$tmp" "$owner"; then
        :
    else
        rm -f -- "$tmp"
        exit 1
    fi
fi
(
    IFS=$(printf '\037')
    exec "$@" $FIXTURE_REMAP
)
# Cargo cannot see the remaps, which name the checkout, so it would take another checkout's newer
# build for this one's. As a variable the crate read, they make it compile this one again.
if [ -n "$out" ] && [ -f "$out/$crate$extra.d" ]; then
    printf '\n# env-dep:FIXTURE_REMAP=%s\n' "$FIXTURE_REMAP" >>"$out/$crate$extra.d"
fi
