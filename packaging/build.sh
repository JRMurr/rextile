#!/usr/bin/env bash
# Builds what dist packs, and puts it beside dist.toml, where dist looks.
set -euo pipefail
cd "$(dirname "$0")"

packages=(rextile rextile-term rextile-mount)
target=${CARGO_DIST_TARGET:?dist sets it}

# Without what .cargo/config.toml sets for the tests.
export RUSTFLAGS=

cargo build --release --locked --target "$target" "${packages[@]/#/--package=}"
for package in "${packages[@]}"; do
    install -m755 "../target/$target/release/$package" .
done
install -m755 ../share/rex-or .

version=$(sed -n 's/^version = "\(.*\)"/\1/p' dist.toml)
built=$(./rextile --version)
if [[ $built != "rextile $version" ]]; then
    echo "dist.toml has version $version, but this is $built" >&2
    exit 1
fi
