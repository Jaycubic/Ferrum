// SPDX-License-Identifier: AGPL-3.0-only

use std::fmt::Write as _;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use lettre::address::{Address, Envelope};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport as _, Tokio1Executor};
use lynerrum_identity::mail::Mail;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc2822;

use crate::config;
use crate::jobs::JobError;

const TIMEOUT: Duration = Duration::from_secs(15);
/// The port where TLS starts at once. On any other, STARTTLS must succeed first.
const TLS_PORT: u16 = 465;

/// How mail leaves Lynerrum.
#[derive(Clone)]
pub enum Mailer {
    /// Mail waits in the database.
    Off,
    /// Writes mail, with its codes and links, to the worker's log.
    Log,
    Smtp(Box<Smtp>),
}

/// The mail server, and who the mail is from.
#[derive(Clone)]
pub struct Smtp {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Address,
}

impl std::fmt::Debug for Mailer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Off => "Off",
            Self::Log => "Log",
            Self::Smtp(_) => "Smtp(..)",
        })
    }
}

impl Mailer {
    /// Reads the settings. It does not connect yet.
    pub fn from_environment() -> Result<Self, String> {
        match config::setting("LYNERRUM_MAIL")?.as_deref() {
            None | Some("off") => {
                tracing::warn!(
                    "LYNERRUM_MAIL is not set: mail waits and nobody can sign in with a code"
                );
                Ok(Self::Off)
            }
            Some("log-dev-only") => {
                tracing::warn!(
                    "mail goes to this log, with sign-in codes: never do this in public"
                );
                Ok(Self::Log)
            }
            Some("smtp") => Self::smtp(),
            Some(_) => Err("LYNERRUM_MAIL must be smtp, off or log-dev-only".to_owned()),
        }
    }

    fn smtp() -> Result<Self, String> {
        let needed = |name: &str| config::setting(name)?.ok_or_else(|| format!("set {name}"));
        let host = needed("LYNERRUM_SMTP_HOST")?;
        let from = needed("LYNERRUM_MAIL_FROM")?
            .parse()
            .map_err(|_| "LYNERRUM_MAIL_FROM is not an email address".to_owned())?;
        let port = match config::setting("LYNERRUM_SMTP_PORT")? {
            None => TLS_PORT,
            Some(port) => port
                .parse()
                .map_err(|_| "LYNERRUM_SMTP_PORT is not a port".to_owned())?,
        };
        let builder = if port == TLS_PORT {
            AsyncSmtpTransport::<Tokio1Executor>::relay(&host)
        } else {
            AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host)
        };
        let mut builder = builder
            .map_err(|error| format!("LYNERRUM_SMTP_HOST: {error}"))?
            .port(port)
            .timeout(Some(TIMEOUT));
        if let Some(user) = config::setting("LYNERRUM_SMTP_USER")? {
            let password = config::secret("LYNERRUM_SMTP_PASSWORD")?;
            builder = builder.credentials(Credentials::new(user, password));
        }
        Ok(Self::Smtp(Box::new(Smtp {
            transport: builder.build(),
            from,
        })))
    }

    pub async fn send(&self, mail: &Mail) -> Result<(), JobError> {
        match self {
            Self::Off => Err("mail is not set up".into()),
            Self::Log => {
                tracing::info!(
                    to = mail.to,
                    subject = mail.subject,
                    text = mail.text,
                    "mail"
                );
                Ok(())
            }
            Self::Smtp(smtp) => {
                let Smtp { transport, from } = smtp.as_ref();
                let to: Address = mail.to.parse().map_err(|_| "a recipient is not valid")?;
                let envelope = Envelope::new(Some(from.clone()), vec![to])?;
                let text = message(from.as_ref(), mail, OffsetDateTime::now_utc())?;
                let sent =
                    tokio::time::timeout(TIMEOUT, transport.send_raw(&envelope, text.as_bytes()));
                match sent.await {
                    Ok(Ok(_)) => Ok(()),
                    // The server's own words may repeat the address, so only its
                    // code goes on to the log.
                    Ok(Err(error)) => Err(match error.status() {
                        Some(code) => format!("the mail server answered {code}").into(),
                        None if error.is_timeout() => "the mail server is slow".into(),
                        None if error.is_tls() => "no secure connection to the mail server".into(),
                        None => "the mail server cannot be reached".into(),
                    }),
                    Err(_) => Err("the mail server is slow".into()),
                }
            }
        }
    }
}

/// The mail as RFC 5322 wants it. Subject and text go in base64, so nothing in them
/// can be read as a header or a command.
fn message(from: &str, mail: &Mail, now: OffsetDateTime) -> Result<String, JobError> {
    let domain = from.rsplit('@').next().unwrap_or("localhost");
    let mut out = format!(
        "From: <{from}>\r\nTo: <{}>\r\nDate: {}\r\nMessage-ID: <{}@{domain}>\r\n",
        mail.to,
        now.format(&Rfc2822)?,
        mail.id
    );
    out.push_str("Subject:");
    // A line with an encoded word may have 76 characters, and `Subject:` is one part.
    let mut part = String::new();
    for c in mail.subject.chars() {
        if part.len() + c.len_utf8() > 39 {
            write!(out, " =?utf-8?B?{}?=\r\n", STANDARD.encode(&part))?;
            part.clear();
        }
        part.push(c);
    }
    write!(out, " =?utf-8?B?{}?=\r\n", STANDARD.encode(&part))?;
    out.push_str(
        "MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: base64\r\nAuto-Submitted: auto-generated\r\n\r\n",
    );
    let text = mail.text.replace("\r\n", "\n").replace('\n', "\r\n");
    let text = STANDARD.encode(text);
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let (line, after) = rest.split_at(rest.len().min(76));
        out.push_str(line);
        out.push_str("\r\n");
        rest = after;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    #[test]
    fn a_message_has_short_lines_and_no_foreign_headers() {
        let mail = Mail {
            id: Uuid::nil(),
            to: "asha@example.test".into(),
            subject: "नमस्ते, your code for a shop with a rather long name is 123456".into(),
            text: "Hello\nBcc: x@example.test\n".repeat(20),
        };
        let text = message("shop@example.test", &mail, OffsetDateTime::UNIX_EPOCH).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(head.contains("Date: Thu, 01 Jan 1970 00:00:00 +0000"));
        assert!(!text.contains("Bcc"));
        assert!(
            text.split("\r\n")
                .all(|line| line.len() <= 78 && !line.contains('\n'))
        );
        let words: String = head
            .split("=?utf-8?B?")
            .skip(1)
            .map(|word| word.split("?=").next().unwrap())
            .map(|word| String::from_utf8(STANDARD.decode(word).unwrap()).unwrap())
            .collect();
        assert_eq!(words, mail.subject);
        let body = STANDARD.decode(body.replace("\r\n", "")).unwrap();
        assert_eq!(
            String::from_utf8(body).unwrap().replace("\r\n", "\n"),
            mail.text
        );
    }
}
