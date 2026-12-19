#!/usr/bin/env bash
set -euo pipefail

: "${TARGET_DATABASE_URL:?TARGET_DATABASE_URL must be set}"

if [[ -z "${BACKUP_FILE:-}" && -z "${BACKUP_S3_URI:-}" ]]; then
  echo "Set BACKUP_FILE to a local dump or BACKUP_S3_URI to an s3:// object" >&2
  exit 2
fi

AWS_ARGS=()
if [[ -n "${AWS_ENDPOINT_URL:-}" ]]; then
  AWS_ARGS+=(--endpoint-url "$AWS_ENDPOINT_URL")
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

DUMP="$TMP_DIR/backup.dump"
if [[ -n "${BACKUP_FILE:-}" ]]; then
  SOURCE="$BACKUP_FILE"
else
  SOURCE="$BACKUP_S3_URI"
fi

case "$SOURCE" in
  s3://*)
    aws "${AWS_ARGS[@]}" s3 cp "$SOURCE" "$TMP_DIR/backup.dump.gz"
    gunzip -c "$TMP_DIR/backup.dump.gz" > "$DUMP"
    ;;
  *.gz)
    gunzip -c "$SOURCE" > "$DUMP"
    ;;
  *)
    cp "$SOURCE" "$DUMP"
    ;;
esac

pg_restore --clean --if-exists --no-owner --no-privileges \
  --dbname "$TARGET_DATABASE_URL" "$DUMP"

TABLE_COUNT="$(psql "$TARGET_DATABASE_URL" -Atc \
  "select count(*) from information_schema.tables where table_schema = '${PG_SCHEMA:-public}'")"
if [[ "$TABLE_COUNT" -eq 0 ]]; then
  echo "restore verification failed: no tables found in schema ${PG_SCHEMA:-public}" >&2
  exit 1
fi

echo "restore verified: $TABLE_COUNT tables in ${PG_SCHEMA:-public}"
