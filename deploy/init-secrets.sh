#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Makes the passwords and the master key once. It never replaces one that exists:
# without the old master key, sealed data is lost for good.
#   deploy/init-secrets.sh [folder] [database host:port]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
folder=${1:-$here/secrets}
address=${2:-database:5432}
umask 077
mkdir -p "$folder"
# The folder keeps others out. The files in it must be readable by the user inside
# the container, who is nobody on this machine.
chmod 0700 "$folder"

put() {
    [ -e "$folder/$1" ] && return
    printf '%s' "$2" >"$folder/$1"
    chmod 0444 "$folder/$1"
    echo "made $folder/$1"
}
put admin_password "$(openssl rand -hex 24)"
put master_key "$(openssl rand -hex 32)"
for role in owner app worker console backup; do
    put "${role}_password" "$(openssl rand -hex 24)"
    put "${role}_url" "postgres://lynerrum_$role:$(cat "$folder/${role}_password")@$address/lynerrum"
done
# Empty until you write the password of your mail account into it.
put smtp_password ""
echo "Now copy $folder/master_key to a safe place that is not where the backups go."
