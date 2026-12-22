# Install

> Ferrum has no tested release yet. Use this to try it, not to sell. [Go live](go-live.md) lists what is missing.

You need a Linux server with 4 GB of memory, a domain that points to it, and ports 80 and 443 open. Choose containers or systemd.

## With containers

Podman 4.7 or later with a compose provider, or Docker. For Docker write `docker` for `podman`.

```sh
git clone https://github.com/Jaycubic/Ferrum && cd Ferrum
git checkout v0.0.0          # the release you chose
cd deploy
cp .env.example .env         # then edit: image, addresses, e-mail
./init-secrets.sh            # makes passwords and the master key in secrets/
podman compose up -d
podman compose ps            # migrate has ended with 0, the others run
```

**Now copy `secrets/master_key` to a safe place** that is neither this server nor where the backups go. Without it, names, addresses and gateway keys are lost for good.

Before you trust an image, check that GitHub built it from this repository:

```sh
gh attestation verify oci://ghcr.io/jaycubic/ferrum@sha256:... --repo Jaycubic/Ferrum
```

Commands of the program run in the image, as the role that owns the tables:

```sh
podman compose run --rm migrate tenant create north
podman compose run --rm migrate domain add north shop.example.com
```

Add the same address to `FERRUM_HOSTS` in `.env` and run `podman compose up -d proxy`. Caddy gets the certificate at the first visit.

### What the set-up does

- Only Caddy can be reached from outside. The database is on a network without a way out.
- Ferrum runs as an ordinary user, on a read-only file system, without any capability.
- Passwords are files, not variables, so they are not in `podman inspect`. The folder `secrets/` is closed to other users. The files in it are readable, because the user inside the container is nobody on the server.
- Rate limits are Ferrum's work. Caddy passes on the visitor's address in `X-Forwarded-For` and replaces what the visitor claimed.

## With systemd

You need systemd 250 or later (Debian 12, Ubuntu 24.04), PostgreSQL 18 and Caddy on the server. As root, in the unpacked release:

```sh
install -m 0755 bin/ferrum /usr/local/bin/ferrum
mkdir -p /usr/local/share/ferrum /usr/local/lib/ferrum && cp -R web /usr/local/share/ferrum/
install -m 0755 scripts/*.sh /usr/local/lib/ferrum/
deploy/init-secrets.sh /etc/ferrum/secrets 127.0.0.1:5432
runuser -u postgres -- psql < deploy/roles.sql
runuser -u postgres -- psql < deploy/postgres/backup-role.sql
```

Give each role its password from `/etc/ferrum/secrets`, and make the database:

```sh
runuser -u postgres -- psql          # \password asks, so nothing stays in the history
postgres=# \password ferrum_owner
postgres=# \password ferrum_app
postgres=# \password ferrum_worker
postgres=# \password ferrum_console
postgres=# \password ferrum_backup
postgres=# CREATE DATABASE ferrum OWNER ferrum_owner;
postgres=# REVOKE ALL ON DATABASE ferrum FROM PUBLIC;
postgres=# GRANT CONNECT ON DATABASE ferrum TO ferrum_app, ferrum_worker, ferrum_console, ferrum_backup;
```

Then the services:

```sh
useradd --system --no-create-home --shell /usr/sbin/nologin ferrum-backup
install -d -m 0700 -o ferrum-backup /var/backups/ferrum
cp deploy/systemd/* /etc/systemd/system/ && systemctl daemon-reload
systemctl start ferrum-migrate
systemctl enable --now ferrum-serve ferrum-worker ferrum-backup.timer
```

For the operator's console, put `FERRUM_CONSOLE_HOSTS` in `/etc/ferrum/console.env`. Without it the console is off.

For mail, put `FERRUM_MAIL=smtp`, `FERRUM_MAIL_FROM`, `FERRUM_SMTP_HOST` and `FERRUM_SMTP_USER` in `/etc/ferrum/mail.env`, and the password in `/etc/ferrum/secrets/smtp_password`.

For Caddy, use `deploy/Caddyfile` and set `FERRUM_HOSTS`, `ACME_EMAIL` and `FERRUM_UPSTREAM=127.0.0.1:7400` in its service.

## Check

```sh
curl -fsS https://shop.example.com/health/ready && echo ready
curl -sI https://shop.example.com/ | grep -i strict-transport
```

From another machine, the ports 5432 and 7400 must not answer.
