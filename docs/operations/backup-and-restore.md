# Backup and restore

Two things must survive, and they must be kept **apart**:

| What | Where it is | If it is lost | If it is stolen |
|---|---|---|---|
| The database | A file from `backup.sh` | Everything is lost | Orders and amounts can be read; names, addresses and secrets cannot |
| `LYNERRUM_MASTER_KEY` | `secrets/master_key` | Names, addresses and gateway secrets can never be read again | Nothing alone. Together with a copy of the database: everything |

## The master key

Copy it once, right after installation, to two places that are not the backup disk and not the same account: a password manager of the business, and paper in a safe. Write down when, and who can reach them. It does not change, so it needs no nightly copy. If you ever lose the server, you need it on the first day.

## Copies of the database

`scripts/backup.sh <folder>` writes three files: the copy, the number of rows of each table, and checksums. It reads as `lynerrum_backup`, a role that may read everything and change nothing.

- Containers: `podman compose run --rm backup`. Start it nightly with cron or a timer.
- systemd: `lynerrum-backup.timer` does it at half past two and keeps 30 days.

A copy on the same server is lost with the server. Send it elsewhere, encrypted and to an account that can add but not delete, for example with `restic` and object lock. Keep 7 daily, 5 weekly and 12 monthly copies, unless your lawyer says otherwise: old copies also hold the data of customers who asked to be erased.

You lose at most what happened since the last copy: a day. If that is too much, set up continuous archiving of PostgreSQL (`pgBackRest` or `WAL-G`). Lynerrum does not include it.

## The drill, every month

A copy that was never restored is a hope. This restores it into a throwaway database, compares every row count, checks row security, and drops it:

```sh
LYNERRUM_ADMIN_URL_FILE=/root/lynerrum-admin-url scripts/restore-drill.sh /var/backups/lynerrum/lynerrum-....dump
```

Write down the date and the seconds it took. Every three months do it on another machine, with the master key from the safe, start Lynerrum there and open an order. Only that proves that the key is right too.

## Restore for real

1. Stop Lynerrum, so that nobody writes: `podman compose stop serve worker`, or `systemctl stop lynerrum-serve lynerrum-worker`.
2. Restore into a **new** database. The script refuses one that exists.
   ```sh
   LYNERRUM_ADMIN_URL_FILE=/root/lynerrum-admin-url scripts/restore.sh lynerrum-....dump lynerrum_restored
   ```
3. Put the new name in the files `owner_url`, `app_url`, `worker_url` and `backup_url`.
4. Run `lynerrum migrate`. It also checks that shops are kept apart.
5. Start Lynerrum, and compare the last orders with the payment provider's list. **Payments that arrived after the copy was made are missing here and must be entered or refunded.**
6. Keep the old database until all of this is done.
