mod legacy;
#[cfg(test)]
pub(super) mod tests;

use std::{collections::BTreeSet, time::Duration};

use bytes::Bytes;
use rumqttc::{self as v4, Outgoing, TlsConfiguration, Transport, v5, v5::mqttbytes as v5_bytes};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::{Instant, timeout, timeout_at};
use v5_bytes::v5::{PubAckReason, SubscribeReasonCode};
use wormation_credentials::{
    Resolved,
    descriptor::{MQTT_PROTOCOL_VERSION, MqttVersion},
};
use wormation_db::{Uuid, event_triggers};

pub(super) const MAX_PAYLOAD: usize = 256 * 1024;
const MAX_PACKET: usize = MAX_PAYLOAD + 1024;
const KEEP_ALIVE: Duration = Duration::from_secs(10);
const BATCH_SIZE: u16 = 16;
const POLL_WINDOW: Duration = Duration::from_secs(2);
const SESSION_EXPIRY_SECONDS: u32 = 7 * 24 * 60 * 60;

struct ConnectionSettings<'a> {
    host: &'a str,
    port: u16,
    tls: bool,
    login: Option<(&'a str, &'a str)>,
    version: MqttVersion,
}

impl<'a> ConnectionSettings<'a> {
    fn new(credential: &'a Resolved) -> Result<Self, String> {
        let version = MqttVersion::parse(
            credential
                .public
                .get(MQTT_PROTOCOL_VERSION)
                .map(String::as_str),
        )
        .map_err(|error| error.to_string())?;
        let host = super::field(credential, "host")?;
        let tls = super::tls(credential)?;
        let port = super::port(credential, "mqtt")?;
        let login = super::field(credential, "username")
            .ok()
            .map(|username| {
                credential
                    .secrets
                    .get("password")
                    .map(|password| (username, password))
                    .ok_or("missing MQTT password")
            })
            .transpose()?;
        Ok(Self {
            host,
            port,
            tls,
            login,
            version,
        })
    }

    fn error(&self, detail: &str) -> String {
        format!("MQTT {}: {detail}", self.version.as_str())
    }

    fn transport(&self) -> Transport {
        if self.tls {
            Transport::tls_with_config(TlsConfiguration::Rustls(super::tls_client()))
        } else {
            Transport::tcp()
        }
    }
}

enum Session {
    Legacy(legacy::Connection),
    V311(v4::AsyncClient, Box<v4::EventLoop>),
    V5(v5::AsyncClient, Box<v5::EventLoop>),
}

enum Event {
    Connected {
        session_present: bool,
        expiry: Option<u32>,
    },
    Delivery(Delivery),
    Sent(Outgoing),
    SubAck {
        id: u16,
        result: Result<(), String>,
    },
    PubAck {
        id: u16,
        result: Result<(), String>,
    },
    Other,
}

struct Delivery {
    topic: String,
    payload: Bytes,
    ack: Option<u16>,
}

impl Session {
    async fn connect(
        settings: &ConnectionSettings<'_>,
        id: Uuid,
        persistent: bool,
    ) -> Result<(Self, bool), String> {
        let mut session = match settings.version {
            MqttVersion::V31 => {
                Self::Legacy(legacy::Connection::open(settings, id, persistent).await?)
            }
            MqttVersion::V311 => {
                let mut options =
                    v4::MqttOptions::new(id.simple().to_string(), settings.host, settings.port);
                options
                    .set_clean_session(!persistent)
                    .set_manual_acks(persistent)
                    .set_keep_alive(KEEP_ALIVE)
                    .set_max_packet_size(MAX_PACKET, MAX_PACKET)
                    .set_transport(settings.transport());
                if let Some((username, password)) = settings.login {
                    options.set_credentials(username, password);
                }
                let (client, event_loop) = v4::AsyncClient::new(options, 32);
                Self::V311(client, Box::new(event_loop))
            }
            MqttVersion::V5 => {
                let mut options = v5::MqttOptions::new(
                    format!("rm5{}", id.simple()),
                    settings.host,
                    settings.port,
                );
                options
                    .set_clean_start(!persistent)
                    .set_session_expiry_interval(Some(if persistent {
                        SESSION_EXPIRY_SECONDS
                    } else {
                        0
                    }))
                    .set_manual_acks(persistent)
                    .set_keep_alive(KEEP_ALIVE)
                    .set_max_packet_size(Some(MAX_PACKET as u32))
                    .set_outgoing_inflight_upper_limit(1)
                    .set_transport(settings.transport());
                if persistent {
                    options.set_receive_maximum(Some(BATCH_SIZE));
                }
                if let Some((username, password)) = settings.login {
                    options.set_credentials(username, password);
                }
                let (client, event_loop) = v5::AsyncClient::new(options, 32);
                Self::V5(client, Box::new(event_loop))
            }
        };
        match session.poll().await? {
            Event::Connected {
                expiry: Some(0), ..
            } if persistent => {
                Err("broker disabled durable sessions (session expiry is zero)".into())
            }
            Event::Connected {
                session_present, ..
            } => Ok((session, session_present)),
            _ => Err("expected CONNACK from the broker".into()),
        }
    }

    async fn poll(&mut self) -> Result<Event, String> {
        let event = match self {
            Self::Legacy(connection) => event_v4(connection.recv().await?, true)?,
            Self::V311(_, connection) => {
                match connection.poll().await.map_err(|error| error.to_string())? {
                    v4::Event::Incoming(packet) => event_v4(packet, false)?,
                    v4::Event::Outgoing(event) => Event::Sent(event),
                }
            }
            Self::V5(_, connection) => {
                match connection.poll().await.map_err(|error| error.to_string())? {
                    v5::Event::Incoming(packet) => event_v5(packet)?,
                    v5::Event::Outgoing(event) => Event::Sent(event),
                }
            }
        };
        Ok(event)
    }

    // The async clients assign their packet IDs when the queue is polled.
    async fn subscribe(&mut self, topic: &str) -> Result<Option<u16>, String> {
        match self {
            Self::Legacy(connection) => {
                let mut packet = v4::Subscribe::new(topic, v4::QoS::AtLeastOnce);
                packet.pkid = connection.next_packet_id();
                let id = packet.pkid;
                connection.send(v4::Packet::Subscribe(packet)).await?;
                Ok(Some(id))
            }
            Self::V311(client, _) => client
                .subscribe(topic, v4::QoS::AtLeastOnce)
                .await
                .map(|()| None)
                .map_err(|error| error.to_string()),
            Self::V5(client, _) => client
                .subscribe(topic, v5_bytes::QoS::AtLeastOnce)
                .await
                .map(|()| None)
                .map_err(|error| error.to_string()),
        }
    }

    async fn publish(&mut self, topic: &str, payload: String) -> Result<(), String> {
        let mut packet_id = match self {
            Self::Legacy(connection) => {
                let mut packet = v4::Publish::new(topic, v4::QoS::AtLeastOnce, payload);
                packet.pkid = connection.next_packet_id();
                let id = packet.pkid;
                connection.send(v4::Packet::Publish(packet)).await?;
                Some(id)
            }
            Self::V311(client, _) => {
                client
                    .publish(topic, v4::QoS::AtLeastOnce, false, payload)
                    .await
                    .map_err(|error| error.to_string())?;
                None
            }
            Self::V5(client, _) => {
                client
                    .publish(topic, v5_bytes::QoS::AtLeastOnce, false, payload)
                    .await
                    .map_err(|error| error.to_string())?;
                None
            }
        };
        loop {
            match self.poll().await? {
                Event::Sent(Outgoing::Publish(id)) => packet_id = Some(id),
                Event::PubAck { id, result } if packet_id == Some(id) => return result,
                _ => {}
            }
        }
    }
}

fn event_v4(packet: v4::Packet, legacy: bool) -> Result<Event, String> {
    Ok(match packet {
        v4::Packet::ConnAck(ack) if ack.code == v4::ConnectReturnCode::Success => {
            Event::Connected {
                session_present: !legacy && ack.session_present,
                expiry: None,
            }
        }
        v4::Packet::ConnAck(ack) => return Err(format!("connection refused: {:?}", ack.code)),
        v4::Packet::Publish(publish) => Event::Delivery(Delivery {
            topic: publish.topic,
            payload: publish.payload,
            ack: (publish.qos == v4::QoS::AtLeastOnce).then_some(publish.pkid),
        }),
        v4::Packet::SubAck(ack) => Event::SubAck {
            id: ack.pkid,
            result: qos_granted(
                &ack.return_codes,
                v4::SubscribeReasonCode::Success(v4::QoS::AtLeastOnce),
            ),
        },
        v4::Packet::PubAck(ack) => Event::PubAck {
            id: ack.pkid,
            result: Ok(()),
        },
        v4::Packet::Disconnect => return Err("broker disconnected".into()),
        _ => Event::Other,
    })
}

fn event_v5(packet: v5::Incoming) -> Result<Event, String> {
    Ok(match packet {
        v5::Incoming::ConnAck(ack) => Event::Connected {
            session_present: ack.session_present,
            expiry: ack
                .properties
                .and_then(|properties| properties.session_expiry_interval),
        },
        v5::Incoming::Publish(publish) => Event::Delivery(Delivery {
            topic: std::str::from_utf8(&publish.topic)
                .map_err(|_| "broker publish topic is not valid UTF-8")?
                .to_owned(),
            payload: publish.payload,
            ack: (publish.qos == v5_bytes::QoS::AtLeastOnce).then_some(publish.pkid),
        }),
        v5::Incoming::SubAck(ack) => Event::SubAck {
            id: ack.pkid,
            result: qos_granted(
                &ack.return_codes,
                SubscribeReasonCode::Success(v5_bytes::QoS::AtLeastOnce),
            ),
        },
        v5::Incoming::PubAck(ack) => Event::PubAck {
            id: ack.pkid,
            result: match ack.reason {
                PubAckReason::Success | PubAckReason::NoMatchingSubscribers => Ok(()),
                reason => Err(format!("broker rejected publish: {reason:?}")),
            },
        },
        v5::Incoming::Disconnect(packet) => {
            return Err(format!("broker disconnected: {:?}", packet.reason_code));
        }
        _ => Event::Other,
    })
}

fn qos_granted<T: PartialEq + std::fmt::Debug>(codes: &[T], qos_one: T) -> Result<(), String> {
    if codes == [qos_one] {
        Ok(())
    } else {
        Err(format!(
            "broker did not grant a QoS 1 subscription: {codes:?}"
        ))
    }
}

pub(super) async fn test(credential: &Resolved) -> Result<(), String> {
    let settings = ConnectionSettings::new(credential)?;
    timeout(
        super::TIMEOUT,
        Session::connect(&settings, Uuid::new_v4(), false),
    )
    .await
    .map_err(|_| settings.error("connection timed out"))?
    .map(|_| ())
    .map_err(|error| settings.error(&credential.secrets.redact(&error)))
}

pub(super) struct Publisher<'a> {
    settings: ConnectionSettings<'a>,
    session: Option<Session>,
}

impl<'a> Publisher<'a> {
    pub(super) fn new(credential: &'a Resolved) -> Result<Self, String> {
        Ok(Self {
            settings: ConnectionSettings::new(credential)?,
            session: None,
        })
    }

    pub(super) fn discard_session(&mut self, error: &str) -> String {
        // A late acknowledgement must not be attributed to the next item.
        self.session = None;
        self.settings.error(error)
    }

    pub(super) async fn publish(&mut self, topic: &str, payload: String) -> Result<Value, String> {
        let session = match &mut self.session {
            Some(session) => session,
            slot @ None => slot.insert(
                Session::connect(&self.settings, Uuid::new_v4(), false)
                    .await?
                    .0,
            ),
        };
        session.publish(topic, payload).await?;
        Ok(json!({"topic": topic, "published": true}))
    }
}

pub(crate) struct MqttDelivery {
    session: Session,
    pending: BTreeSet<u16>,
}

impl MqttDelivery {
    pub(crate) async fn acknowledge(mut self) -> Result<(), String> {
        timeout(POLL_WINDOW, async {
            for &id in &self.pending {
                match &mut self.session {
                    Session::Legacy(connection) => connection
                        .send(v4::Packet::PubAck(v4::PubAck::new(id)))
                        .await
                        .map_err(|_| "could not send MQTT PUBACK")?,
                    Session::V311(client, _) => {
                        let mut publish = v4::Publish::new("", v4::QoS::AtLeastOnce, vec![]);
                        publish.pkid = id;
                        client
                            .ack(&publish)
                            .await
                            .map_err(|_| "could not queue MQTT PUBACK")?;
                    }
                    Session::V5(client, _) => {
                        let publish = v5_bytes::v5::Publish {
                            qos: v5_bytes::QoS::AtLeastOnce,
                            pkid: id,
                            ..Default::default()
                        };
                        client
                            .ack(&publish)
                            .await
                            .map_err(|_| "could not queue MQTT PUBACK")?;
                    }
                }
            }
            if matches!(self.session, Session::Legacy(_)) {
                return Ok(());
            }
            while !self.pending.is_empty() {
                if let Event::Sent(Outgoing::PubAck(id)) = self
                    .session
                    .poll()
                    .await
                    .map_err(|_| "could not send MQTT PUBACK")?
                {
                    self.pending.remove(&id);
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| "MQTT acknowledgement timed out")?
    }
}

pub(crate) async fn read(
    credential: &Resolved,
    topic: &str,
    session_id: Uuid,
) -> Result<(Vec<event_triggers::Event>, MqttDelivery), String> {
    let settings = ConnectionSettings::new(credential)?;
    read_batch(&settings, topic, session_id)
        .await
        .map_err(|error| settings.error(&error))
}

fn message_event(delivery: Delivery) -> Option<event_triggers::Event> {
    let payload = super::brokers::payload_value(&delivery.payload);
    let id = payload["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 256)?;
    let key = Sha256::digest(format!("{}\0{id}", delivery.topic)).into();
    let input = json!({"topic": delivery.topic, "payload": payload});
    Some(event_triggers::Event { key, input })
}

pub(super) async fn sample(credential: &Resolved, topic: &str) -> Result<Option<Value>, String> {
    if topic.starts_with("$share/") || topic.starts_with("$queue/") {
        return Err("select a non-shared MQTT topic for capture".into());
    }
    let settings = ConnectionSettings::new(credential)?;
    let (mut session, resumed) = Session::connect(&settings, Uuid::new_v4(), false).await?;
    if resumed {
        return Err("the broker did not open an independent clean session".into());
    }
    let until = Instant::now() + Duration::from_secs(10);
    let mut subscription = session.subscribe(topic).await?;
    let mut subscribed = false;
    let mut sample = None;
    loop {
        match timeout_at(until, session.poll()).await {
            Ok(Ok(Event::Sent(Outgoing::Subscribe(id)))) => subscription = Some(id),
            Ok(Ok(Event::SubAck { id, result })) if subscription == Some(id) => {
                result?;
                subscribed = true;
            }
            Ok(Ok(Event::Delivery(delivery))) if sample.is_none() && delivery.topic == topic => {
                sample = Some(
                    message_event(delivery)
                        .ok_or("the MQTT message needs a stable string payload.id")?
                        .input,
                );
            }
            Ok(Err(error)) => return Err(settings.error(&error)),
            Err(_) if !subscribed => return Err("subscription acknowledgement timed out".into()),
            Err(_) => return Ok(None),
            _ => {}
        }
        if subscribed && sample.is_some() {
            return Ok(sample);
        }
    }
}

async fn read_batch(
    settings: &ConnectionSettings<'_>,
    topic: &str,
    session_id: Uuid,
) -> Result<(Vec<event_triggers::Event>, MqttDelivery), String> {
    let (mut session, resumed) = Session::connect(settings, session_id, true).await?;
    let mut subscribed = resumed;
    let mut subscription_id = if resumed {
        None
    } else {
        session.subscribe(topic).await?
    };
    let until = Instant::now() + POLL_WINDOW;
    let mut received = 0;
    let mut events = Vec::new();
    let mut pending = BTreeSet::new();
    while (!subscribed || received < BATCH_SIZE) && Instant::now() < until {
        match timeout_at(until, session.poll()).await {
            Ok(Ok(Event::Sent(Outgoing::Subscribe(id)))) => subscription_id = Some(id),
            Ok(Ok(Event::SubAck { id, result })) if subscription_id == Some(id) => {
                result?;
                subscribed = true;
            }
            Ok(Ok(Event::Delivery(delivery))) if received < BATCH_SIZE => {
                received += 1;
                if let Some(id) = delivery.ack {
                    pending.insert(id);
                }
                if let Some(event) = message_event(delivery) {
                    events.push(event);
                } else {
                    tracing::warn!("MQTT trigger ignored a message without a stable string id");
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => return Err(error),
            Err(_) => break,
        }
    }
    if !subscribed {
        return Err("subscription acknowledgement timed out".into());
    }
    Ok((events, MqttDelivery { session, pending }))
}
