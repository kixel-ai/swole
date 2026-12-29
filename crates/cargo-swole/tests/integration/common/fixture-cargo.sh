#!/bin/sh
set -eu
if [ "$1" = bench ]; then
    # Swole prepends one or two workspace remaps. Keep them on the workspace wrapper,
    # where they identify the generated member, and leave dependency flags unchanged.
    sep=$(printf '\037')
    flags=${CARGO_ENCODED_RUSTFLAGS-}
    remap=
    while [ -n "$flags" ]; do
        first=${flags%%"$sep"*}
        case "$first" in
            --remap-path-prefix=*'=${workspace}')
                remap=${remap:+$remap$sep}$first
                if [ "$flags" = "$first" ]; then
                    flags=
                else
                    flags=${flags#*"$sep"}
                fi
                ;;
            *) break ;;
        esac
    done
    [ -n "$remap" ] || exit 1
    export FIXTURE_REMAP=$remap
    if [ -n "$flags" ]; then
        export CARGO_ENCODED_RUSTFLAGS=$flags
    else
        unset CARGO_ENCODED_RUSTFLAGS
    fi
    export RUSTC_WORKSPACE_WRAPPER="$CARGO_TARGET_DIR/bin/member"
    # Keep explicitly requested base targets separate from head outputs.
    for arg do
        case "$arg" in
            --target-dir=*) export CARGO_BUILD_BUILD_DIR="$CARGO_TARGET_DIR/base" ;;
        esac
    done
fi
PATH=$FIXTURE_PATH exec cargo "$@"
