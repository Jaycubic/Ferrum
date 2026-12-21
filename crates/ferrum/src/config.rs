// SPDX-License-Identifier: AGPL-3.0-only

use std::env::{self, VarError};

pub const HELP: &str = "\
Connection strings, such as postgres://ferrum_app:password@localhost/ferrum:
  FERRUM_OWNER_URL   for migrate, tenant and key
  FERRUM_APP_URL     for serve
  FERRUM_WORKER_URL  for worker
Add _FILE to a name to give the path of a file that holds the string.
FERRUM_LOG sets how much is logged: error, warn, info or debug.";

/// Reads a connection string from the variable `name`, or from the file named by
/// `name` with `_FILE` added. Errors never contain the string.
pub fn url(name: &str) -> Result<String, String> {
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

fn read(name: &str) -> Result<Option<String>, String> {
    match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(VarError::NotPresent) => Ok(None),
        Err(VarError::NotUnicode(_)) => Err(format!("{name} is not valid text")),
    }
}
