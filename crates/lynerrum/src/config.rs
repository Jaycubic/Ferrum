// SPDX-License-Identifier: AGPL-3.0-only

use std::env::{self, VarError};

pub const HELP: &str = "\
Connection strings, such as postgres://lynerrum_app:password@localhost/lynerrum:
  LYNERRUM_OWNER_URL   for migrate, tenant, domain, key and staff
  LYNERRUM_APP_URL     for serve
  LYNERRUM_WORKER_URL  for worker
  LYNERRUM_CONSOLE_URL for serve, if the operator's console is on
LYNERRUM_MASTER_KEY is 64 hexadecimal characters, from `openssl rand -hex 32`, for
serve, worker and staff. Personal data and secrets are sealed with it: back it up apart
from the database, because without it they cannot be read.
Add _FILE to one of these names, or to LYNERRUM_SMTP_PASSWORD, to give the path of a
file that holds the string.
LYNERRUM_MAIL says how the worker sends mail:
  smtp          with LYNERRUM_SMTP_HOST, LYNERRUM_MAIL_FROM, and if needed
                LYNERRUM_SMTP_PORT (465), LYNERRUM_SMTP_USER and LYNERRUM_SMTP_PASSWORD.
                The connection always uses TLS
  log-dev-only  writes it to the log, with sign-in codes. For development only
  off           keeps it waiting. This is the default
The operator's console, for serve and operator:
  LYNERRUM_CONSOLE_HOSTS  where it answers, separated by commas. Without it, it is off
  LYNERRUM_SHOP_DOMAIN    new shops answer at <short name>.<this domain>
  LYNERRUM_SIGN_UP        `on` lets strangers open a shop on the plan `trial`
  LYNERRUM_CLOSING_DAYS   from closing a shop to deleting it, 7 to 365. Usually 30
LYNERRUM_LOG sets how much is logged: error, warn, info or debug.";

/// Reads a secret, such as a connection string, from the variable `name`, or from the file named by
/// `name` with `_FILE` added. Errors never contain the string.
pub fn secret(name: &str) -> Result<String, String> {
    let file_name = format!("{name}_FILE");
    match (read(name)?, read(&file_name)?) {
        (Some(_), Some(_)) => Err(format!("set {name} or {file_name}, not both")),
        (Some(url), None) => Ok(url),
        (None, Some(path)) => std::fs::read_to_string(&path)
            .map(|url| url.trim().to_owned())
            .map_err(|error| format!("cannot read {path}, named by {file_name}: {error}")),
        (None, None) => Err(format!("set {name} or {file_name}")),
    }
}

/// A setting that is no secret and may be missing. An empty one is missing too.
pub fn setting(name: &str) -> Result<Option<String>, String> {
    Ok(read(name)?
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty()))
}

fn read(name: &str) -> Result<Option<String>, String> {
    match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(VarError::NotPresent) => Ok(None),
        Err(VarError::NotUnicode(_)) => Err(format!("{name} is not valid text")),
    }
}
