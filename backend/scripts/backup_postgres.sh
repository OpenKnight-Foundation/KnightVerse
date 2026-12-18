#!/usr/bin/env bash
set -euo pipefail

: "${DATABASE_URL:?DATABASE_URL must be set}"
: "${BACKUP_S3_URI:?BACKUP_S3_URI must be set (for example s3://knightverse-backups/db)}"

S3_PREFIX="${BACKUP_S3_URI%/}"
KEEP_DAILY="${KEEP_DAILY:-14}"
AWS_ARGS=()
if [[ -n "${AWS_ENDPOINT_URL:-}" ]]; then
  AWS_ARGS+=(--endpoint-url "$AWS_ENDPOINT_URL")
fi

STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
FILE="knightverse-${STAMP}.dump"
KEY="daily/knightverse-${STAMP}.dump.gz"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

pg_dump --format=custom --no-owner --no-privileges "$DATABASE_URL" > "$TMP_DIR/$FILE"
gzip -c "$TMP_DIR/$FILE" > "$TMP_DIR/$FILE.gz"
sha256sum "$TMP_DIR/$FILE.gz" | awk '{print $1}' > "$TMP_DIR/$FILE.gz.sha256"

aws "${AWS_ARGS[@]}" s3 cp "$TMP_DIR/$FILE.gz" "$S3_PREFIX/$KEY"
aws "${AWS_ARGS[@]}" s3 cp "$TMP_DIR/$FILE.gz.sha256" "$S3_PREFIX/$KEY.sha256"

mapfile -t expired < <(
  aws "${AWS_ARGS[@]}" s3 ls "$S3_PREFIX/daily/" --recursive \
    | awk '{print $4}' \
    | grep '^daily/.*\.dump\.gz$' \
    | sort -r \
    | tail -n "+$((KEEP_DAILY + 1))" || true
)

for old_key in "${expired[@]:-}"; do
  [[ -n "$old_key" ]] || continue
  aws "${AWS_ARGS[@]}" s3 rm "$S3_PREFIX/$old_key"
  aws "${AWS_ARGS[@]}" s3 rm "$S3_PREFIX/$old_key.sha256" || true
done

echo "backup complete: $S3_PREFIX/$KEY"
