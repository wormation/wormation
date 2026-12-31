mod fetch;
mod mutate;
mod read_limit;

use async_imap::{Client, Session, types::Fetch};
use futures_util::TryStreamExt;
use read_limit::ReadLimit;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::{TlsConnector, client::TlsStream};
use wormation_credentials::Resolved;
use wormation_db::event_triggers::Event;

pub use fetch::register;
#[cfg(test)]
pub(crate) use fetch::tests::{claim_run, stored_message};

type MailSession = Session<ReadLimit<TlsStream<TcpStream>>>;

async fn connect(credential: &Resolved) -> Result<MailSession, String> {
    let host = super::field(credential, "host")?;
    let port = super::port(credential, "imap")?;
    let user = super::field(credential, "username")?;
    let password = credential
        .secrets
        .get("password")
        .ok_or("missing IMAP password")?;
    let hostname = rustls::pki_types::ServerName::try_from(host.to_owned())
        .map_err(|_| "invalid IMAP hostname")?;
    let socket = TcpStream::connect((host, port))
        .await
        .map_err(|error| error.to_string())?;
    let stream = TlsConnector::from(super::tls_client())
        .connect(hostname, socket)
        .await
        .map_err(|error| error.to_string())?;
    let mut client = Client::new(ReadLimit::new(
        stream,
        fetch::MAX_MESSAGE_BYTES + 128 * 1024,
    ));
    client
        .read_response()
        .await
        .map_err(|error| error.to_string())?
        .ok_or("IMAP server closed the connection")?;
    client
        .login(user, password)
        .await
        .map_err(|(error, _)| credential.secrets.redact(&error.to_string()))
}

pub async fn test(credential: &Resolved) -> Result<(), String> {
    let mut session = connect(credential).await?;
    session.logout().await.map_err(|error| error.to_string())
}

fn message_event(mailbox: &str, validity: u32, uid: u32, message: &Fetch) -> Event {
    let key = Sha256::digest(format!("{validity}:{uid}")).into();
    let input = json!({
        "mailbox":mailbox,"uid":uid,"uidValidity":validity,
        "receivedAt":message.internal_date(),"size":message.size,
    });
    Event { key, input }
}

pub(super) async fn sample(credential: &Resolved, mailbox: &str) -> Result<Option<Value>, String> {
    let mut session = connect(credential).await?;
    latest_metadata(&mut session, mailbox).await
}

async fn latest_metadata(
    session: &mut Session<
        impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + std::fmt::Debug,
    >,
    mailbox: &str,
) -> Result<Option<Value>, String> {
    let selected = session
        .examine(mailbox)
        .await
        .map_err(|error| error.to_string())?;
    let validity = selected.uid_validity.ok_or("mailbox has no UID validity")?;
    if selected.exists == 0 {
        return Ok(None);
    }
    let mut messages = session
        .fetch(
            selected.exists.to_string(),
            "(UID INTERNALDATE RFC822.SIZE)",
        )
        .await
        .map_err(|error| error.to_string())?;
    let message = messages
        .try_next()
        .await
        .map_err(|error| error.to_string())?;
    Ok(message.and_then(|message| {
        message
            .uid
            .map(|uid| message_event(mailbox, validity, uid, &message).input)
    }))
}

#[cfg(test)]
#[tokio::test]
async fn sample_uses_read_only_examine_and_metadata_without_flags_or_body() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};

    let (client, peer) = duplex(4096);
    let server = tokio::spawn(async move {
        let mut peer = BufReader::new(peer);
        peer.write_all(b"* OK IMAP fixture ready\r\n")
            .await
            .unwrap();
        for (command, response) in [
            ("LOGIN ", ""),
            (
                "EXAMINE \"INBOX\"",
                "* 2 EXISTS\r\n* OK [UIDVALIDITY 9]\r\n",
            ),
            (
                "FETCH 2 (UID INTERNALDATE RFC822.SIZE)",
                "* 2 FETCH (UID 42 RFC822.SIZE 512)\r\n",
            ),
        ] {
            let mut line = String::new();
            peer.read_line(&mut line).await.unwrap();
            let (tag, actual) = line.trim_end().split_once(' ').unwrap();
            if command == "LOGIN " {
                assert!(actual.starts_with(command));
            } else {
                assert_eq!(actual, command);
            }
            peer.write_all(format!("{response}{tag} OK fixture\r\n").as_bytes())
                .await
                .unwrap();
        }
        let mut extra = String::new();
        assert_eq!(peer.read_line(&mut extra).await.unwrap(), 0);
    });
    let mut client = Client::new(client);
    client.read_response().await.unwrap().unwrap();
    let mut session = client.login("fixture", "example").await.unwrap();
    let input = latest_metadata(&mut session, "INBOX")
        .await
        .unwrap()
        .unwrap();
    drop(session);
    server.await.unwrap();
    wormation_triggers::sample::validate_example(
        wormation_triggers::event::IMAP,
        &json!({}),
        &input,
    )
    .unwrap();
    assert_eq!(
        input,
        json!({"mailbox":"INBOX","uidValidity":9,"uid":42,"size":512,"receivedAt":null})
    );
}

pub async fn read(
    credential: &Resolved,
    mailbox: &str,
    state: &Value,
) -> Result<(Vec<Event>, Value), String> {
    let mut session = connect(credential).await?;
    let selected = session
        .examine(mailbox)
        .await
        .map_err(|error| error.to_string())?;
    let validity = selected.uid_validity.ok_or("mailbox has no UID validity")?;
    let latest = selected
        .uid_next
        .ok_or("mailbox has no next UID")?
        .saturating_sub(1);
    let previous = state["uid"]
        .as_u64()
        .and_then(|uid| u32::try_from(uid).ok())
        .unwrap_or(latest);
    if state["uidValidity"] != validity || previous >= latest {
        return Ok((Vec::new(), json!({"uidValidity":validity,"uid":latest})));
    }
    let end = latest.min(previous.saturating_add(100));
    let uids = format!("{}:{end}", previous + 1);
    let mut messages = session
        .uid_fetch(uids, "(UID INTERNALDATE RFC822.SIZE)")
        .await
        .map_err(|error| error.to_string())?;
    let mut events = Vec::new();
    while let Some(message) = messages
        .try_next()
        .await
        .map_err(|error| error.to_string())?
    {
        let Some(uid) = message.uid else { continue };
        if (previous + 1..=end).contains(&uid) {
            events.push(message_event(mailbox, validity, uid, &message));
        }
    }
    Ok((events, json!({"uidValidity":validity,"uid":end})))
}
