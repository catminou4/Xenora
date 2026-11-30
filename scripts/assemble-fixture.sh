#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu

cd "$(dirname "$0")/.."
llvm_bin=${LLVM_BIN:-$(brew --prefix llvm)/bin}
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
case "${1:-}" in
  --check|"") ;;
  *) printf '%s\n' 'usage: scripts/assemble-fixture.sh [--check]' >&2; exit 2 ;;
esac
mode=${1:-}

fixtures='add bitwise-branch float-exact or shifts ashr
    x9-constant-vs x9-constant-ps x9-varying-vs x9-varying-ps x9-transform-vs
    scalar-alu vector-compare scalar-logic scalar-compare scalar-unary scalar-saveexec
    scalar-arith
    scalar-immediate vector-integer vector-compare-ft vector-vcc vop3-integer
    vop3-compare vector-unary vector-compare-64 vector-compare-16 scalar-memory runtime-branch
    vector-round vector-compare-f32 vop3-compare-f32
    vector-f32 vop3-float-975 llvm-xcheck
    image-sample-lz-dmask1 image-sample-lz-dmask8 image-sample-lz-dmask5
    image-sample-lz-dmaskf image-sample-l-lod0 image-sample-l-lod1
    vector-convert'

prep_fixtures='prep-vop3p-dot prep-vopc-cmpx prep-fma prep-mimg-image-load prep-mimg-image-load-mip prep-ds-exchange
    prep-mubuf-multiword prep-sopp-loop-zero prep-sopp-loop-one prep-sopp-loop-multi
    prep-sopp-loop-unproven prep-dpp-lanes'

assemble_set() {
    directory=$1
    shift
    for name in "$@"; do
        "$llvm_bin/llvm-mc" -triple=amdgcn-amd-amdhsa -mcpu=gfx1030 -mattr=+wavefrontsize32 \
            -filetype=obj "$directory/$name.s" -o "$scratch/$name.o"
        "$llvm_bin/llvm-objcopy" -O binary --only-section=.text "$scratch/$name.o" "$scratch/$name.bin"
    done
}

check_set() {
    directory=$1
    shift
    # A tool failure leaves every checked-in fixture at its original bytes.
    for name in "$@"; do
        if [ "$mode" = --check ]; then
            cmp "$scratch/$name.bin" "$directory/$name.bin"
        else
            cp "$scratch/$name.bin" "$directory/$name.bin"
        fi
    done
}

# The word splitting here is intentional: both variables are controlled lists.
# shellcheck disable=SC2086
assemble_set fixtures/rdna2 $fixtures
# shellcheck disable=SC2086
assemble_set fixtures/rdna2-preparation $prep_fixtures
# shellcheck disable=SC2086
check_set fixtures/rdna2 $fixtures
# shellcheck disable=SC2086
check_set fixtures/rdna2-preparation $prep_fixtures
