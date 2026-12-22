# Install

> Lynerrum has no tested release yet. Use this to try it, not to sell. [Go live](go-live.md) lists what is missing.

You need a Linux server with 4 GB of memory, a domain that points to it, and ports 80 and 443 open. Choose containers or systemd.

## With containers

Podman 4.7 or later with a compose provider, or Docker. For Docker write `docker` for `podman`.

```sh
git clone https://github.com/Jaycubic/lynerrum && cd lynerrum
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
gh attestation verify oci://ghcr.io/jaycubic/lynerrum@sha256:... --repo Jaycubic/lynerrum
```

Commands of the program run in the image, as the role that owns the tables:

```sh
podman compose run --rm migrate tenant create north
podman compose run --rm migrate domain add north shop.example.com
```

Add the same address to `LYNERRUM_HOSTS` in `.env` and run `podman compose up -d proxy`. Caddy gets the certificate at the first visit.

### What the set-up does

- Only Caddy can be reached from outside. The database is on a network without a way out.
- Lynerrum runs as an ordinary user, on a read-only file system, without any capability.
- Passwords are files, not variables, so they are not in `podman inspect`. The folder `secrets/` is closed to other users. The files in it are readable, because the user inside the container is nobody on the server.
- Rate limits are Lynerrum's work. Caddy passes on the visitor's address in `X-Forwarded-For` and replaces what the visitor claimed.

## With systemd

You need systemd 250 or later (Debian 12, Ubuntu 24.04), PostgreSQL 18 and Caddy on the server. As root, in the unpacked release:

```sh
install -m 0755 bin/lynerrum /usr/local/bin/lynerrum
mkdir -p /usr/local/share/lynerrum /usr/local/lib/lynerrum && cp -R web /usr/local/share/lynerrum/
install -m 0755 scripts/*.sh /usr/local/lib/lynerrum/
deploy/init-secrets.sh /etc/lynerrum/secrets 127.0.0.1:5432
runuser -u postgres -- psql < deploy/roles.sql
runuser -u postgres -- psql < deploy/postgres/backup-role.sql
```

Give each role its password from `/etc/lynerrum/secrets`, and make the database:

```sh
runuser -u postgres -- psql          # \password asks, so nothing stays in the history
postgres=# \password lynerrum_owner
postgres=# \password lynerrum_app
postgres=# \password lynerrum_worker
postgres=# \password lynerrum_console
postgres=# \password lynerrum_backup
postgres=# CREATE DATABASE lynerrum OWNER lynerrum_owner;
postgres=# REVOKE ALL ON DATABASE lynerrum FROM PUBLIC;
postgres=# GRANT CONNECT ON DATABASE lynerrum TO lynerrum_app, lynerrum_worker, lynerrum_console, lynerrum_backup;
```

Then the services:

```sh
useradd --system --no-create-home --shell /usr/sbin/nologin lynerrum-backup
install -d -m 0700 -o lynerrum-backup /var/backups/lynerrum
cp deploy/systemd/* /etc/systemd/system/ && systemctl daemon-reload
systemctl start lynerrum-migrate
systemctl enable --now lynerrum-serve lynerrum-worker lynerrum-backup.timer
```

For the operator's console, put `LYNERRUM_CONSOLE_HOSTS` in `/etc/lynerrum/console.env`. Without it the console is off.

For mail, put `LYNERRUM_MAIL=smtp`, `LYNERRUM_MAIL_FROM`, `LYNERRUM_SMTP_HOST` and `LYNERRUM_SMTP_USER` in `/etc/lynerrum/mail.env`, and the password in `/etc/lynerrum/secrets/smtp_password`.

For Caddy, use `deploy/Caddyfile` and set `LYNERRUM_HOSTS`, `ACME_EMAIL` and `LYNERRUM_UPSTREAM=127.0.0.1:7400` in its service.

## Check

```sh
curl -fsS https://shop.example.com/health/ready && echo ready
curl -sI https://shop.example.com/ | grep -i strict-transport
```

From another machine, the ports 5432 and 7400 must not answer.
