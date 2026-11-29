#!/bin/sh
# Prints the Homebrew formula for a release from its SHA256SUMS.
# Usage: homebrew-formula.sh VERSION BASE_URL SHA256SUMS
set -eu

version=$1
base=$2
sums=$3

archive() {
  name="termada-$1.tar.gz"
  sum=$(awk -v f="$name" '$2 == f { print $1 }' "$sums")
  if [ -z "$sum" ]; then
    echo "no checksum for $name in $sums" >&2
    exit 1
  fi
  printf '      url "%s/%s"\n      sha256 "%s"\n' "$base" "$name" "$sum"
}

macos_arm=$(archive aarch64-apple-darwin)
macos_intel=$(archive x86_64-apple-darwin)
linux_arm=$(archive aarch64-unknown-linux-musl)
linux_intel=$(archive x86_64-unknown-linux-musl)

cat <<FORMULA
class Termada < Formula
  desc "Run, review and control coding agents across machines"
  homepage "https://termada.dev"
  version "$version"
  license "Apache-2.0"

  on_macos do
    on_arm do
$macos_arm
    end
    on_intel do
$macos_intel
    end
  end

  on_linux do
    on_arm do
$linux_arm
    end
    on_intel do
$linux_intel
    end
  end

  def install
    bin.install "termada"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/termada --version")
  end
end
FORMULA
