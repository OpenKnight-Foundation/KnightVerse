# PostgreSQL backup and restore

## Backup schedule

`backend/scripts/backup_postgres.sh` creates a custom-format `pg_dump`, gzips it,
uploads it to `BACKUP_S3_URI/daily/`, and uploads a SHA-256 checksum alongside
it. `KEEP_DAILY` (default `14`) controls how many daily objects are retained.

Install the script on the deployment host and schedule it with cron:

```bash
sudo install -m 0755 backend/scripts/backup_postgres.sh /usr/local/bin/backup_postgres.sh
sudo install -m 0600 /dev/null /etc/knightverse/backup.env
sudo crontab -e
```

Use `backend/scripts/backup.cron.example` as the cron entry. The environment
file must contain:

```bash
DATABASE_URL=postgresql://knightverse:PASSWORD@localhost:5432/knightverse
BACKUP_S3_URI=s3://knightverse-backups/postgres
AWS_ACCESS_KEY_ID=...
AWS_SECRET_ACCESS_KEY=...
AWS_REGION=us-east-1
# AWS_ENDPOINT_URL=https://s3.example.com   # only for S3-compatible storage
KEEP_DAILY=14
```

The cron entry sources the file and logs output to
`/var/log/knightverse-backup.log`.

## Restore runbook

Use a scratch database first. Never restore directly over production.

1. List recent backups:

   ```bash
   aws s3 ls "$BACKUP_S3_URI/daily/" --recursive | sort -r | head
   ```

2. Download the chosen object and verify its checksum:

   ```bash
   aws s3 cp "$BACKUP_S3_URI/daily/knightverse-20260101T020000Z.dump.gz" .
   aws s3 cp "$BACKUP_S3_URI/daily/knightverse-20260101T020000Z.dump.gz.sha256" .
   sha256sum -c knightverse-20260101T020000Z.dump.gz.sha256
   ```

3. Create an empty scratch database:

   ```bash
   psql "$ADMIN_DATABASE_URL" -c 'DROP DATABASE IF EXISTS knightverse_restore_test'
   psql "$ADMIN_DATABASE_URL" -c 'CREATE DATABASE knightverse_restore_test'
   ```

4. Restore and verify:

   ```bash
   TARGET_DATABASE_URL=postgresql://knightverse:PASSWORD@localhost:5432/knightverse_restore_test \
   BACKUP_FILE=./knightverse-20260101T020000Z.dump.gz \
   backend/scripts/restore_postgres.sh
   ```

   The script runs `pg_restore --clean --if-exists` and fails if no tables exist
   afterward.

5. Spot-check application data, then point a staging instance at the scratch
   database and run the API smoke checks before considering a production
   restore.

## Monthly CI verification

`.github/workflows/postgres-backup-restore.yml` runs on the first day of each
month and on demand. It fetches the newest object from `BACKUP_S3_URI`, restores
it into a clean Postgres service database with `restore_postgres.sh`, and runs a
table-count smoke check. Missing secrets or an unreadable backup fail the job,
so restore regressions are detected before they are needed in an incident.
