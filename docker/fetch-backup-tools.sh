#!/bin/sh
# The pinned restic and rclone binaries (automatic backups, docs/AUTO_BACKUP.md): downloaded from their official GitHub releases and
# checked against the SHA-256 written here. Used by the Dockerfile and by CI, so both run the same versions.
# Usage: fetch-backup-tools.sh <output folder>. To update: change the version and both checksums from the release's SHA256SUMS file.
set -eu
RESTIC_VERSION=0.20.0
RCLONE_VERSION=1.76.1
out="${1:?output folder}"
case "$(uname -m)" in
    x86_64) arch=amd64; restic_sha=0ccd9fa7885074a24603b051e01bf9bd8b5e45d6a1791e9d9887e9e9372107f7; rclone_sha=76e009a1d5d9325eeec3f9e0f6140c48f7b06a8cc66cec4d8ce8f1024ffa6c31 ;;
    aarch64 | arm64) arch=arm64; restic_sha=1188daded239bccb5952a01d2ad33e77a0d3dc34f9d9fc1e7fdda618d44938ef; rclone_sha=3eef4b7ed3f71f9d8c37ab63939caafb35f61441819bb91c53b4ce5c1181c698 ;;
    *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;;
esac
mkdir -p "$out"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
curl -fsSL --retry 3 -o "$work/restic.bz2" "https://github.com/restic/restic/releases/download/v${RESTIC_VERSION}/restic_${RESTIC_VERSION}_linux_${arch}.bz2"
curl -fsSL --retry 3 -o "$work/rclone.zip" "https://github.com/rclone/rclone/releases/download/v${RCLONE_VERSION}/rclone-v${RCLONE_VERSION}-linux-${arch}.zip"
echo "$restic_sha  $work/restic.bz2" | sha256sum -c -
echo "$rclone_sha  $work/rclone.zip" | sha256sum -c -
bunzip2 -c "$work/restic.bz2" > "$out/restic"
unzip -p "$work/rclone.zip" "rclone-v${RCLONE_VERSION}-linux-${arch}/rclone" > "$out/rclone"
chmod 0755 "$out/restic" "$out/rclone"
"$out/restic" version
"$out/rclone" version
