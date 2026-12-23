//! A read-only LDAP client: StartTLS, simple bind and paged searches. `ldap3` was not an option,
//! because its parser recurses without limit, so one hostile reply aborts the whole worker.
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::{Buf, BytesMut};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};
use wormation_credentials::{Resolved, descriptor::LdapSecurity};

use super::{
    ber::{
        self, ENUMERATED, INTEGER, Malformed, OCTETS, Reader, SEQUENCE, SET, number, sequence, tlv,
    },
    filter,
};

const MAX_MESSAGE: usize = 8 * 1024 * 1024;
const MAX_VALUE: usize = 1024 * 1024;
pub(super) const MAX_ENTRIES: usize = 10_000;
const PAGE: usize = 500;
pub(super) const TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(3)
} else {
    crate::TIMEOUT
};

const START_TLS: &[u8] = b"1.3.6.1.4.1.1466.20037";
const PAGED: &[u8] = b"1.2.840.113556.1.4.319";
const BIND: u8 = 0x60;
const BOUND: u8 = 0x61;
const UNBIND: u8 = 0x42;
const SEARCH: u8 = 0x63;
const ENTRY: u8 = 0x64;
const DONE: u8 = 0x65;
const ABANDON: u8 = 0x50;
const REFERENCE: u8 = 0x73;
const EXTENDED: u8 = 0x77;
const EXTENDED_DONE: u8 = 0x78;
const CONTROLS: u8 = 0xa0;

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

#[derive(Debug)]
pub(super) enum Failure {
    /// This search failed, but the connection still works.
    Refused(String),
    Lost(String),
}

impl Failure {
    pub fn message(self) -> String {
        match self {
            Self::Refused(message) | Self::Lost(message) => message,
        }
    }
}

impl From<Malformed> for Failure {
    fn from(_: Malformed) -> Self {
        Self::Lost("the server sent an invalid LDAP message".into())
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        Self::Lost(format!("the LDAP connection failed: {error}"))
    }
}

struct Message {
    op: u8,
    body: Vec<u8>,
    controls: Vec<u8>,
}

/// The common start of every final reply.
struct Outcome {
    code: u32,
    text: String,
}

impl Outcome {
    fn read(body: &[u8]) -> Result<Self, Malformed> {
        let mut reader = Reader(body);
        let code = reader.number(ENUMERATED)?;
        reader.expect(OCTETS)?;
        let text: String = reader.text(OCTETS)?.chars().take(500).collect();
        Ok(Self { code, text })
    }

    fn describe(&self) -> String {
        let meaning = match self.code {
            1 => "operations error; the server may require a sign-in",
            3 => "the server's time limit was exceeded",
            4 => "the server's size limit was exceeded; narrow the search",
            7 => "the server does not support simple authentication",
            8 | 13 => "the server requires an encrypted or stronger sign-in",
            10 => "the server referred to another directory; referrals are not followed",
            11 => "an administrative limit was exceeded; narrow the search",
            12 => "the server does not support a required feature",
            32 => "the base DN does not exist or is not visible",
            34 => "the DN is invalid",
            48 | 49 => "the bind DN or password was rejected",
            50 => "access was denied",
            51 | 52 => "the server is busy or unavailable",
            53 => "the server refused the operation",
            _ => "the operation failed",
        };
        let text = self.text.trim_matches(['\0', ' ', '\n']);
        if text.is_empty() {
            format!("{meaning} (LDAP result {})", self.code)
        } else {
            format!("{meaning} (LDAP result {}: {text})", self.code)
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Scope {
    Base = 0,
    OneLevel = 1,
    Subtree = 2,
}

pub(super) struct Search<'a> {
    pub base: &'a str,
    pub scope: Scope,
    pub filter: &'a [u8],
    pub attributes: &'a [String],
    pub limit: usize,
}

#[derive(Default)]
pub(super) struct Found {
    pub entries: Vec<Entry>,
    pub truncated: bool,
    pub referrals: usize,
}

pub(super) struct Entry {
    dn: String,
    attributes: Vec<(String, Vec<Value>)>,
}

impl Entry {
    pub fn output(self) -> Value {
        let attributes: serde_json::Map<_, _> = self
            .attributes
            .into_iter()
            .map(|(name, values)| (name, Value::Array(values)))
            .collect();
        json!({"dn": self.dn, "attributes": attributes})
    }
}

/// What one execution may still return.
pub(super) struct Budget {
    pub entries: usize,
    pub bytes: usize,
}

impl Budget {
    fn spend(&mut self, bytes: usize) -> Result<(), Failure> {
        self.bytes = self.bytes.checked_sub(bytes).ok_or_else(|| {
            Failure::Refused("the results exceed 8 MiB; request fewer attributes or entries".into())
        })?;
        Ok(())
    }
}

pub(super) struct Client {
    stream: Box<dyn Io>,
    buffer: BytesMut,
    id: u32,
}

impl Client {
    pub async fn connect(
        credential: &Resolved,
        tls: &std::sync::Arc<rustls::ClientConfig>,
    ) -> Result<Self, String> {
        let host = crate::field(credential, "host")?;
        let security = LdapSecurity::parse(credential.public.get("tls").map(String::as_str))
            .map_err(|error| error.to_string())?;
        let default = if security == LdapSecurity::Ldaps {
            636
        } else {
            389
        };
        let port = crate::port(credential, default)?;
        let user = credential.public.get("bindDn").map_or("", String::as_str);
        let password = credential.secrets.get("password").unwrap_or_default();
        // Servers may accept a name without a password as an anonymous sign-in.
        if user.is_empty() != password.is_empty() {
            return Err(
                "enter both a bind DN and a password, or neither for anonymous access".into(),
            );
        }
        let bound = async {
            let stream = TcpStream::connect((host, port)).await?;
            let mut client = Self {
                stream: Box::new(stream),
                buffer: BytesMut::new(),
                id: 0,
            };
            if security == LdapSecurity::StartTls {
                let request = sequence(EXTENDED, &[tlv(0x80, START_TLS)]);
                let outcome = client.call(request, EXTENDED_DONE).await?;
                if outcome.code != 0 {
                    return Err(Failure::Refused(format!(
                        "the server refused StartTLS, so no password was sent: {}",
                        outcome.describe()
                    )));
                }
                if !client.buffer.is_empty() {
                    return Err(Malformed.into());
                }
            }
            if security != LdapSecurity::Disable {
                let name = rustls::pki_types::ServerName::try_from(host.to_owned())
                    .map_err(|_| Failure::Lost("the host name is invalid".into()))?;
                let connector = tokio_rustls::TlsConnector::from(tls.clone());
                client.stream = Box::new(
                    connector
                        .connect(name, client.stream)
                        .await
                        .map_err(|error| Failure::Lost(format!("TLS failed: {error}")))?,
                );
            }
            let request = sequence(
                BIND,
                &[
                    number(INTEGER, 3),
                    tlv(OCTETS, user.as_bytes()),
                    tlv(0x80, password.as_bytes()),
                ],
            );
            let outcome = client.call(request, BOUND).await?;
            if outcome.code != 0 {
                return Err(Failure::Refused(outcome.describe()));
            }
            Ok(client)
        };
        tokio::time::timeout(TIMEOUT, bound)
            .await
            .map_err(|_| "LDAP connection timed out")?
            .map_err(|error| format!("LDAP sign-in failed: {}", error.message()))
    }

    async fn send(&mut self, op: Vec<u8>, controls: Option<Vec<u8>>) -> Result<(), Failure> {
        self.id += 1;
        let mut parts = vec![number(INTEGER, self.id), op];
        parts.extend(controls.map(|controls| tlv(CONTROLS, &controls)));
        self.stream.write_all(&sequence(SEQUENCE, &parts)).await?;
        self.stream.flush().await?;
        Ok(())
    }

    /// The next message for the current request. Late replies to abandoned ones are dropped.
    async fn receive(&mut self) -> Result<Message, Failure> {
        loop {
            let (start, length) = loop {
                if let Some((tag, start, length)) = ber::header(&self.buffer)? {
                    if tag != SEQUENCE {
                        return Err(Malformed.into());
                    }
                    if length > MAX_MESSAGE {
                        return Err(Failure::Lost(
                            "the server sent more than 8 MiB at once".into(),
                        ));
                    }
                    break (start, length);
                }
                self.fill().await?;
            };
            while self.buffer.len() < start + length {
                self.fill().await?;
            }
            self.buffer.advance(start);
            let content = self.buffer.split_to(length);
            let mut reader = Reader(&content);
            let id = reader.number(INTEGER)?;
            let (op, body) = reader.next()?;
            if id == 0 {
                let reason = Outcome::read(body)?.describe();
                return Err(Failure::Lost(format!("the server disconnected: {reason}")));
            }
            if id != self.id {
                continue;
            }
            let controls = if reader.is_empty() {
                Vec::new()
            } else {
                reader.expect(CONTROLS)?.to_vec()
            };
            return Ok(Message {
                op,
                body: body.to_vec(),
                controls,
            });
        }
    }

    async fn fill(&mut self) -> Result<(), Failure> {
        if self.stream.read_buf(&mut self.buffer).await? == 0 {
            return Err(Failure::Lost(
                "the server closed the LDAP connection".into(),
            ));
        }
        Ok(())
    }

    async fn call(&mut self, request: Vec<u8>, reply: u8) -> Result<Outcome, Failure> {
        self.send(request, None).await?;
        let message = self.receive().await?;
        if message.op != reply {
            return Err(Malformed.into());
        }
        Ok(Outcome::read(&message.body)?)
    }

    pub async fn search(
        &mut self,
        search: &Search<'_>,
        budget: &mut Budget,
    ) -> Result<Found, Failure> {
        let work = async {
            let mut found = self.pages(search, budget).await?;
            for entry in &mut found.entries {
                self.complete(entry, budget).await?;
            }
            Ok(found)
        };
        tokio::time::timeout(TIMEOUT, work)
            .await
            .unwrap_or_else(|_| Err(Failure::Lost("the LDAP search timed out".into())))
    }

    async fn pages(&mut self, search: &Search<'_>, budget: &mut Budget) -> Result<Found, Failure> {
        let mut found = Found::default();
        let mut cookie = Vec::new();
        loop {
            // One entry more than allowed shows that the result is truncated.
            let page = PAGE.min(search.limit + 1 - found.entries.len());
            let attributes: Vec<_> = search
                .attributes
                .iter()
                .map(|name| tlv(OCTETS, name.as_bytes()))
                .collect();
            let request = sequence(
                SEARCH,
                &[
                    tlv(OCTETS, search.base.as_bytes()),
                    number(ENUMERATED, search.scope as u32),
                    number(ENUMERATED, 0),
                    number(INTEGER, 0),
                    number(INTEGER, TIMEOUT.as_secs() as u32),
                    filter::no(),
                    search.filter.to_vec(),
                    sequence(SEQUENCE, &attributes),
                ],
            );
            let paging = sequence(
                SEQUENCE,
                &[number(INTEGER, page as u32), tlv(OCTETS, &cookie)],
            );
            let control = sequence(SEQUENCE, &[tlv(OCTETS, PAGED), tlv(OCTETS, &paging)]);
            self.send(request, Some(control)).await?;
            let controls = loop {
                let message = self.receive().await?;
                match message.op {
                    ENTRY => {
                        if found.entries.len() == search.limit {
                            found.truncated = true;
                            self.abandon().await?;
                            return Ok(found);
                        }
                        match read_entry(&message.body, budget) {
                            Ok(entry) => found.entries.push(entry),
                            Err(error) => {
                                self.abandon().await?;
                                return Err(error);
                            }
                        }
                    }
                    REFERENCE => found.referrals += 1,
                    DONE => {
                        let outcome = Outcome::read(&message.body)?;
                        if outcome.code != 0 {
                            return Err(Failure::Refused(outcome.describe()));
                        }
                        break message.controls;
                    }
                    // Intermediate replies carry nothing that was asked for.
                    0x79 => {}
                    _ => return Err(Malformed.into()),
                }
            };
            cookie = read_cookie(&controls)?;
            if cookie.is_empty() {
                return Ok(found);
            }
        }
    }

    /// Active Directory returns long attributes in ranges, such as `member;range=0-1499`.
    async fn complete(&mut self, entry: &mut Entry, budget: &mut Budget) -> Result<(), Failure> {
        for index in 0..entry.attributes.len() {
            while let Some((name, end)) = split_range(&entry.attributes[index].0) {
                let name = name.to_owned();
                let Some(end) = end else {
                    entry.attributes[index].0 = name;
                    break;
                };
                let next = format!("{name};range={}-*", end + 1);
                let search = Search {
                    base: &entry.dn,
                    scope: Scope::Base,
                    filter: b"\x87\x0bobjectClass",
                    attributes: &[next],
                    limit: 1,
                };
                // A part of an entry does not count as another entry.
                budget.entries += 1;
                let more = self
                    .pages(&search, budget)
                    .await?
                    .entries
                    .into_iter()
                    .flat_map(|entry| entry.attributes)
                    .find(|(found, _)| {
                        split_range(found)
                            .is_some_and(|(found, _)| found.eq_ignore_ascii_case(&name))
                    });
                let Some((range, values)) = more.filter(|(range, values)| {
                    !values.is_empty()
                        && split_range(range).is_some_and(|(_, next)| next.is_none_or(|n| n > end))
                }) else {
                    return Err(Failure::Refused(format!(
                        "the server did not return all values of `{name}`"
                    )));
                };
                entry.attributes[index].0 = range;
                entry.attributes[index].1.extend(values);
            }
        }
        Ok(())
    }

    async fn abandon(&mut self) -> Result<(), Failure> {
        let current = number(INTEGER, self.id);
        self.send(tlv(ABANDON, &current[2..]), None).await
    }

    pub async fn close(mut self) {
        let closing = async {
            let _ = self.send(tlv(UNBIND, &[]), None).await;
            let _ = self.stream.shutdown().await;
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), closing).await;
    }
}

/// The name and, unless this is the last part, the number of the last returned value.
fn split_range(name: &str) -> Option<(&str, Option<u32>)> {
    let at = name.to_ascii_lowercase().rfind(";range=")?;
    let (_, end) = name[at + 7..].split_once('-')?;
    Some((
        &name[..at],
        if end == "*" {
            None
        } else {
            Some(end.parse().ok()?)
        },
    ))
}

fn read_entry(body: &[u8], budget: &mut Budget) -> Result<Entry, Failure> {
    budget.entries = budget
        .entries
        .checked_sub(1)
        .ok_or_else(|| Failure::Refused("one execution returns at most 10,000 entries".into()))?;
    let mut reader = Reader(body);
    let dn = reader.text(OCTETS)?;
    budget.spend(dn.len() + 32)?;
    let mut list = reader.open(SEQUENCE)?;
    let mut attributes: Vec<(String, Vec<Value>)> = Vec::new();
    while !list.is_empty() {
        let mut attribute = list.open(SEQUENCE)?;
        let name = attribute.text(OCTETS)?;
        let mut set = attribute.open(SET)?;
        let bare = name.split(';').next().unwrap_or_default();
        if ["userPassword", "unicodePwd"]
            .iter()
            .any(|secret| bare.eq_ignore_ascii_case(secret))
        {
            continue;
        }
        budget.spend(name.len() + 8)?;
        let mut values = Vec::new();
        while !set.is_empty() {
            let bytes = set.expect(OCTETS)?;
            if bytes.len() > MAX_VALUE {
                return Err(Failure::Refused(format!(
                    "a value of `{name}` exceeds 1 MiB; leave this attribute out"
                )));
            }
            let value = match std::str::from_utf8(bytes) {
                Ok(text) => json!(text),
                Err(_) => json!({"base64": STANDARD.encode(bytes)}),
            };
            // Escapes and Base64 count as they are stored.
            budget.spend(value.to_string().len() + 1)?;
            values.push(value);
        }
        attributes.push((name, values));
    }
    // Active Directory adds an empty `member` next to `member;range=0-1499`.
    let ranged: Vec<_> = attributes
        .iter()
        .filter_map(|(name, _)| split_range(name).map(|(name, _)| name.to_owned()))
        .collect();
    attributes.retain(|(name, values)| !(values.is_empty() && ranged.contains(name)));
    Ok(Entry { dn, attributes })
}

fn read_cookie(controls: &[u8]) -> Result<Vec<u8>, Malformed> {
    let mut controls = Reader(controls);
    while !controls.is_empty() {
        let mut control = controls.open(SEQUENCE)?;
        if control.expect(OCTETS)? != PAGED {
            continue;
        }
        while !control.is_empty() {
            let (tag, value) = control.next()?;
            if tag == OCTETS {
                let mut paging = Reader(value).open(SEQUENCE)?;
                paging.expect(INTEGER)?;
                return paging.expect(OCTETS).map(<[u8]>::to_vec);
            }
        }
    }
    Ok(Vec::new())
}
