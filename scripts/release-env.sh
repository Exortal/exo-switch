#!/usr/bin/env bash
# Source before a release build. Keep each path in one rustc argument.
if [[ -n ${CARGO_ENCODED_RUSTFLAGS:-} ]]; then
  flags=("$CARGO_ENCODED_RUSTFLAGS")
else
  read -r -a flags <<< "${RUSTFLAGS:-}"
fi
flags+=("--remap-path-prefix=$HOME=/home/builder" "--remap-path-prefix=$PWD=/src/exo-switch")
if [[ -n ${CARGO_HOME:-} ]]; then flags+=("--remap-path-prefix=$CARGO_HOME=/cargo"); fi
if [[ ${CARGO_TARGET_DIR:-} = /* ]]; then flags+=("--remap-path-prefix=$CARGO_TARGET_DIR=/build/exo-switch"); fi
export CARGO_ENCODED_RUSTFLAGS
CARGO_ENCODED_RUSTFLAGS="$(IFS=$'\x1f'; printf %s "${flags[*]}")"
unset flags
