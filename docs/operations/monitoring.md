# Monitoring and alerts

Lynerrum has no metrics endpoint yet. What it does have is enough to know whether shops are selling.

## What to watch

| Question | How to ask | Wake somebody when |
|---|---|---|
| Is the shop open? | From another network, each minute: `https://<shop>/health/ready` answers 200 | 3 failures in a row |
| Does the process live? | `/health/live`, by the supervisor. Never restart because of `ready`: a restart does not repair a database | It restarted 3 times in 10 minutes |
| Do background jobs run? | `GET /console/health`: `worker_seen_at`, `queue_depth`, `failed_jobs` | Not seen for 5 minutes, or the queue grows for 15 |
| Do people buy? | Orders in the last hour against the same hour last week | None in an hour that always has some |
| Do payments arrive? | Orders in `payment_pending` older than 30 minutes | More than usual: the gateway or its messages are broken |
| Is there room? | Disk of the database and of the backups | Over 80% |
| Did the backup work? | Age and size of the newest `.dump` | Older than 26 hours, or half the usual size |
| Will certificates last? | Days until the certificate ends | Under 14 |

Send alerts through something that is not on the same server.

## The log

One line for each event on standard error. `LYNERRUM_LOG` is `error`, `warn`, `info` or `debug`. Every answer has an `x-request-id`; search the log for it.

- `podman compose logs --since 1h serve`
- `journalctl -u lynerrum-serve --since -1h`

Look at once at: anything with `error`; `not ready`; many answers of 401 or 429 from a few addresses, which is somebody guessing passwords; many 503, which means the database is too slow or a transaction holds locks.

Logs hold no names, addresses or keys, and the attack suite checks that. Caddy's log hides receipt tokens and the last part of addresses. Keep both for 90 days.

## In the database

```sql
-- Transactions that have been open too long. None should be older than seconds.
SELECT pid, usename, now() - xact_start AS age, wait_event_type, left(query, 80)
FROM pg_stat_activity WHERE xact_start < now() - interval '30 seconds';
```
