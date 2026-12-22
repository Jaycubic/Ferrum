# How Lynerrum reserves stock: the benchmark

Measured on 21 December 2026 with `crates/lynerrum-bench`. **Decision: one row per unit about to be sold.** The first design, a quantity split over eight "stripes", lost and was replaced before release.

## What was compared

Each buyer reserves one unit of the same product, again and again, in a transaction of its own.

| Name | Design |
|---|---|
| `counter` | One row with the quantity, updated only if enough is left |
| `units` | One row per unit, made 1,000 at a time; a buyer skips rows that are locked |
| `stripes` | The quantity split over 8 rows; a buyer takes any that is not locked, or waits for all of them |

All three use the same 20 connections, tenant checks, row security and hold row.

**The rule, fixed before measuring:** keep `stripes` if its median throughput is at least that of `units` and its p99 is no worse. Otherwise build the winner behind the same interface.

## Results

Medians, with 200 buyers. No run had errors, and none sold more than there was, including when 200 buyers wanted the last 100 units.

| Run | | `counter` | `units` | `stripes` |
|---|---|---:|---:|---:|
| 1 | per second | 783 | 781 | 731 |
| | p99, ms | 334 | 387 | 312 |
| 2 (decided) | per second | 1,319 | **3,339** | 990 |
| | p99, ms | 203 | **105** | 253 |
| 3 (as shipped) | per second | 1,317 | **2,042** | 1,058 |
| | p99, ms | 200 | **166** | 236 |

**Run 1 did not settle it.** PostgreSQL was limited to 2 CPUs and was held back in 129 of 225 periods in a repeat of the run, and the container's port proxy used 50% to 78% of a core. `units` alone varied from 497 to 1,216 per second. `stripes` lost this run too, by a little.

**Run 2** removed the proxy and allowed 6 CPUs. No strategy was changed. Before it started, we wrote down that it would decide, whichever way it went.

**Run 3** measures the code in `lynerrum-stock`. It is slower than the prototype of run 2 because it also records what each hold contains, keeps an index of held units, and lets go of a failed attempt's locks. Without the last, buyers deadlocked when a product sold out; a test found that.

## Why stripes lost

Probably because there were more connections (20) than stripes (8). Most buyers found every stripe locked and took the slow path, which waits for all eight. That is worse than one counter. More stripes might do better; we did not try, because the rule was to use the winner.

## Against the targets

| Target | Result |
|---|---|
| 1,000 reservations per second of one product | Met: 2,042 |
| p99 under 50 ms | **Not met**: 166 ms |

With 200 buyers always asking and 20 connections, most of that time is spent waiting for a connection: at 2,042 per second, 200 buyers wait about 98 ms on average whatever the design. This server is also smaller than the reference machine. The latency target must be measured again on that machine, at a fixed rate of arrivals.

## Limits of this benchmark

- One product, one unit at a time, on a server that also runs other applications (load average about 5 of 16 threads).
- The program and the database share the machine.
- Paying for and releasing holds were tested for correctness, not speed.

## Set-up

Two Intel Xeon E5620 processors at 2.40 GHz (16 threads in total), 8 GB of memory, a PERC H700 RAID volume. PostgreSQL 18 in rootless Podman with 1 GB of memory and normal durability. To repeat it:

```sh
cargo build --release -p lynerrum-bench
LYNERRUM_TEST_BENCH=1 scripts/test-db.sh \
    target/release/lynerrum-bench --buyers 200 --seconds 5 --rounds 4
```

## Raw output

Run 1:

```text
round strategy  per-second  p50-ms  p99-ms  errors
    1 counter          783   251.7   341.5       0
    1 units            781   262.4   386.5       0
    1 stripes          731   271.1   312.7       0
    2 units            497   398.2   545.2       0
    2 stripes          738   271.8   301.3       0
    2 counter          799   245.1   312.8       0
    3 stripes          697   286.7   312.0       0
    3 counter          783   250.7   334.0       0
    3 units           1216   180.7   213.6       0

selling out: 200 buyers, 100 units
counter  sold 100
units    sold 100
stripes  sold 100

median of 3 rounds, 200 buyers
strategy  per-second  p50-ms  p99-ms  errors  oversold
counter          783   250.7   334.0       0         0
units            781   262.4   386.5       0         0
stripes          731   271.8   312.0       0         0
```

Run 2:

```text
round strategy  per-second  p50-ms  p99-ms  errors
    1 counter         1277   150.3   241.0       0
    1 units           1627   115.1   224.0       0
    1 stripes          986   203.3   235.2       0
    2 units           3319    58.9   105.4       0
    2 stripes          998   204.2   252.5       0
    2 counter         1325   146.3   199.5       0
    3 stripes          991   204.2   263.8       0
    3 counter         1342   144.5   192.3       0
    3 units           3345    58.3   105.8       0
    4 counter         1298   148.9   205.2       0
    4 units           3340    56.2    99.6       0
    4 stripes          961   204.3   373.6       0
    5 units           3339    58.3    99.1       0
    5 stripes          990   206.9   232.8       0
    5 counter         1319   146.2   202.7       0

selling out: 200 buyers, 100 units
counter  sold 100
units    sold 100
stripes  sold 100

median of 5 rounds, 200 buyers
strategy  per-second  p50-ms  p99-ms  errors  oversold
counter         1319   146.3   202.7       0         0
units           3339    58.3   105.4       0         0
stripes          990   204.2   252.5       0         0
```

Run 3:

```text
round strategy  per-second  p50-ms  p99-ms  errors
    1 counter         1321   147.1   197.1       0
    1 units           1482   127.6   217.5       0
    1 stripes         1058   192.1   219.7       0
    2 units           2042    96.6   165.5       0
    2 stripes         1056   191.7   235.5       0
    2 counter         1317   146.2   210.2       0
    3 stripes         1037   194.7   244.4       0
    3 counter         1313   147.5   199.3       0
    3 units           2043    97.0   150.3       0
    4 counter         1307   148.5   200.1       0
    4 units           2024    96.2   148.2       0
    4 stripes         1067   188.9   217.4       0

selling out: 200 buyers, 100 units
counter  sold 100
units    sold 100
stripes  sold 100

median of 4 rounds, 200 buyers
strategy  per-second  p50-ms  p99-ms  errors  oversold
counter         1317   147.5   200.1       0         0
units           2042    97.0   165.5       0         0
stripes         1058   192.1   235.5       0         0
```
