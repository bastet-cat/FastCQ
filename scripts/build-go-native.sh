#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
go_os="${1:-$(go env GOOS)}"
go_arch="${2:-$(go env GOARCH)}"
host_os="$(go env GOHOSTOS)"
host_arch="$(go env GOHOSTARCH)"

if [[ "${go_os}/${go_arch}" != "${host_os}/${host_arch}" ]]; then
  echo "build the native Rust library on a ${go_os}/${go_arch} runner; cgo cross-compilation is not configured" >&2
  exit 2
fi

case "${go_os}/${go_arch}" in
  linux/amd64) rust_target="x86_64-unknown-linux-gnu"; library="libfastcq.so" ;;
  linux/arm64) rust_target="aarch64-unknown-linux-gnu"; library="libfastcq.so" ;;
  darwin/amd64) rust_target="x86_64-apple-darwin"; library="libfastcq.dylib" ;;
  darwin/arm64) rust_target="aarch64-apple-darwin"; library="libfastcq.dylib" ;;
  *)
    echo "unsupported cgo target: ${go_os}/${go_arch}; supported: linux/{amd64,arm64}, darwin/{amd64,arm64}" >&2
    exit 2
    ;;
esac

rustup target add "${rust_target}"
cargo build --manifest-path "${repo_root}/Cargo.toml" --release --lib --target "${rust_target}"

lib_dir="${repo_root}/bindings/go/lib/${go_os}_${go_arch}"
mkdir -p "${lib_dir}"
cp "${repo_root}/target/${rust_target}/release/${library}" "${lib_dir}/${library}"
