# Upgrade

Migrations only add, and nothing undoes them. So the way back is the backup, and the backup comes first.

1. Read the release notes. Try the upgrade on a copy if you have many orders: `scripts/restore.sh` makes one.
2. Make a copy and **see it finish**.
   Containers: `podman compose run --rm backup`. systemd: `systemctl start lynerrum-backup`.
3. Check the new image or archive with `gh attestation verify`.
4. Replace the program.
   - Containers: put the new image with its digest in `.env`, then `podman compose up -d`. The new `migrate` runs first; if it fails, the new `serve` does not start.
   - systemd: install the new files, `systemctl start lynerrum-migrate`, and only if that succeeds `systemctl restart lynerrum-serve lynerrum-worker`.
5. Look at `/health/ready`, place a test order in a shop of your own, and watch the log for ten minutes.

Visitors wait up to 15 seconds while `serve` restarts. Requests that have begun are finished.

## If it goes wrong

- **The migration failed.** Each migration is one transaction, so the failed one left nothing. Start the old version again and report the message.
- **The new version misbehaves.** If the release notes say that the old program can use the new tables, start the old one. Otherwise [restore](backup-and-restore.md) the copy from step 2. Orders placed since then are lost with it, so decide quickly.

PostgreSQL itself: minor versions (18.6 to 18.7) need only the new image and a restart. A new major version needs `pg_upgrade` or a restore into a new server.
