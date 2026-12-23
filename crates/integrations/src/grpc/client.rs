//! One HTTP/2 connection to a gRPC server, with the installation's network policy.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error as _,
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use http::Uri;
use hyper_util::rt::TokioIo;
use prost::Message;
use prost_reflect::{
    DynamicMessage, MessageDescriptor, MethodDescriptor, prost_types::FileDescriptorProto,
};
use reqwest::Url;
use tokio::{net::TcpStream, time::Instant};
use tonic::{
    Code, Request, Status,
    client::Grpc,
    codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder},
    metadata::{Ascii, KeyAndValueRef, MetadataKey, MetadataMap, MetadataValue},
    transport::{Channel, ClientTlsConfig, Endpoint},
};
use wormation_credentials::Resolved;
use wormation_nodes::{HttpOptions, apply_http_credential, is_public};
use zeroize::Zeroizing;

use super::definition::{self, Definition, MAX_LOADED_BYTES, clip};

pub(super) const MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REFLECTION_SERVICES: usize = 200;

/// `https://host:port`, or `http://` for plaintext HTTP/2.
pub(super) fn endpoint(value: &str) -> Result<Url, String> {
    let url = Url::parse(value.trim())
        .map_err(|_| "enter a server URL such as https://api.example.com:443")?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.path(), "" | "/")
        || url.query().is_some()
        || url.fragment().is_some()
        || value.contains("{{")
    {
        return Err(
            "use a literal http:// or https:// server URL without a path, user or query".into(),
        );
    }
    Ok(url)
}

/// Resolves the name, checks the addresses and connects only to a checked one, so
/// a second lookup cannot return something else.
#[derive(Clone)]
struct Connector {
    public_only: bool,
    loopback_only: bool,
}

impl tower_service::Service<Uri> for Connector {
    type Response = TokioIo<TcpStream>;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = io::Result<Self::Response>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let this = self.clone();
        Box::pin(async move {
            let host = uri.host().unwrap_or_default().trim_matches(['[', ']']);
            let port = uri
                .port_u16()
                .unwrap_or(if uri.scheme_str() == Some("https") {
                    443
                } else {
                    80
                });
            let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
                .await
                .map_err(|_| io::Error::other("cannot resolve the server name"))?
                .filter(|address| this.allows(address.ip()))
                .collect();
            if addresses.is_empty() {
                return Err(io::Error::other("server blocked by network policy"));
            }
            let stream = TcpStream::connect(&addresses[..]).await?;
            stream.set_nodelay(true)?;
            Ok(TokioIo::new(stream))
        })
    }
}

impl Connector {
    fn allows(&self, ip: IpAddr) -> bool {
        (!self.public_only || is_public(ip))
            && (!self.loopback_only || ip.to_canonical().is_loopback())
    }
}

pub(super) struct Client {
    channel: Channel,
    /// Credential metadata, already limited to this origin.
    auth: Option<(MetadataKey<Ascii>, MetadataValue<Ascii>)>,
    secret: Zeroizing<String>,
}

pub(super) struct Reply {
    pub message: DynamicMessage,
    pub metadata: MetadataMap,
    pub trailers: MetadataMap,
}

impl Client {
    pub(super) async fn connect(
        url: &Url,
        network: &HttpOptions,
        credential: Option<&Resolved>,
    ) -> Result<Self, String> {
        if !network.allows(url) {
            return Err("server blocked by network policy".into());
        }
        let https = url.scheme() == "https";
        let mut secret = Zeroizing::new(String::new());
        let auth = match credential {
            None => None,
            Some(credential) => {
                if !may_authenticate(url) {
                    return Err(PLAINTEXT.into());
                }
                let mut request = reqwest::Request::new(reqwest::Method::POST, url.clone());
                secret = apply_http_credential(&mut request, credential)?;
                let (name, value) = request
                    .headers()
                    .iter()
                    .next()
                    .ok_or("this credential cannot be sent as metadata")?;
                let name = MetadataKey::from_bytes(name.as_str().as_bytes())
                    .ok()
                    .filter(|name| !reserved(name.as_str()))
                    .ok_or("this credential uses a metadata name reserved by gRPC")?;
                let mut value = MetadataValue::try_from(value.as_bytes())
                    .map_err(|_| "credential has an invalid metadata value")?;
                value.set_sensitive(true);
                Some((name, value))
            }
        };
        let mut endpoint = Endpoint::from_shared(url.to_string())
            .map_err(|_| "invalid server URL")?
            .connect_timeout(CONNECT_TIMEOUT)
            // Long error texts arrive percent-encoded in the trailers.
            .http2_max_header_list_size(64 * 1024)
            .user_agent(concat!("wormation/", env!("CARGO_PKG_VERSION")))
            .map_err(|_| "invalid user agent")?;
        if https {
            endpoint = endpoint
                .tls_config(ClientTlsConfig::new().with_native_roots())
                .map_err(|_| "cannot prepare TLS")?;
        }
        let connector = Connector {
            public_only: network.deny_private_networks,
            loopback_only: !https && credential.is_some(),
        };
        let channel = endpoint
            .connect_with_connector(connector)
            .await
            .map_err(|error| format!("cannot connect to the gRPC server: {}", cause(&error)))?;
        Ok(Self {
            channel,
            auth,
            secret,
        })
    }

    /// Also removes the encoded form of a Basic credential.
    pub(super) fn secret(&self) -> &str {
        &self.secret
    }

    pub(super) fn owns(&self, name: &str) -> bool {
        self.auth
            .as_ref()
            .is_some_and(|(own, _)| own.as_str() == name)
    }

    /// Sends one call. The client never repeats it.
    pub(super) async fn call(
        &self,
        method: &MethodDescriptor,
        message: DynamicMessage,
        metadata: MetadataMap,
        deadline: Duration,
    ) -> Result<Reply, Status> {
        let started = Instant::now();
        let mut request = Request::new(tokio_stream::iter([message]));
        *request.metadata_mut() = metadata;
        self.authorize(&mut request);
        request.set_timeout(deadline);
        let mut grpc = self.grpc();
        let work = async {
            grpc.ready().await.map_err(unready)?;
            // Unlike `unary`, this keeps trailers apart from the initial metadata.
            let response = grpc
                .streaming(
                    request,
                    route(&definition::path(method))?,
                    Dynamic(method.output()),
                )
                .await?;
            let (metadata, mut stream, _) = response.into_parts();
            let message = stream.message().await?;
            let trailers = stream.trailers().await?.unwrap_or_default();
            Ok(Reply {
                message: message
                    .ok_or_else(|| Status::internal("the server sent no response message"))?,
                metadata,
                trailers,
            })
        };
        let result = tokio::time::timeout(deadline, work)
            .await
            .unwrap_or_else(|_| Err(Status::deadline_exceeded("")));
        // tonic reports its own timer as CANCELLED.
        result.map_err(|status| match status.code() {
            Code::Cancelled if started.elapsed() >= deadline => Status::deadline_exceeded(""),
            _ => status,
        })
    }

    fn grpc(&self) -> Grpc<Channel> {
        Grpc::new(self.channel.clone())
            .max_decoding_message_size(MAX_MESSAGE_BYTES)
            .max_encoding_message_size(MAX_MESSAGE_BYTES)
    }

    fn authorize<T>(&self, request: &mut Request<T>) {
        if let Some((name, value)) = &self.auth {
            request.metadata_mut().insert(name.clone(), value.clone());
        }
    }

    /// Asks the server for its services, preferring the stable reflection version.
    pub(super) async fn reflect(&self) -> Result<Definition, String> {
        let mut last = String::new();
        for version in ["v1", "v1alpha"] {
            match self.reflect_with(version).await {
                Ok(files) => return definition::definition(files, None),
                Err(Reflection::Unsupported) => {
                    last = "the server does not offer reflection; upload its .proto files".into();
                }
                Err(Reflection::Failed(error)) => return Err(error),
            }
        }
        Err(last)
    }

    async fn reflect_with(&self, version: &str) -> Result<Vec<FileDescriptorProto>, Reflection> {
        let services = self
            .ask(version, Question::Services("*".into()))
            .await?
            .services
            .unwrap_or_default()
            .service
            .into_iter()
            .map(|service| service.name)
            .filter(|name| !name.starts_with("grpc.reflection."))
            .collect::<Vec<_>>();
        if services.len() > REFLECTION_SERVICES {
            return Err(Reflection::Failed(
                "the server lists more than 200 services".into(),
            ));
        }
        let mut files = BTreeMap::new();
        let mut size = 0;
        for service in services {
            self.collect(version, Question::Symbol(service), &mut files, &mut size)
                .await?;
        }
        // Servers may answer without the imports.
        let mut asked = BTreeSet::new();
        while let Some(missing) = files
            .values()
            .flat_map(|file: &FileDescriptorProto| &file.dependency)
            .find(|name| !files.contains_key(*name) && !asked.contains(*name))
            .cloned()
        {
            asked.insert(missing.clone());
            self.collect(version, Question::File(missing), &mut files, &mut size)
                .await?;
        }
        Ok(files.into_values().collect())
    }

    async fn collect(
        &self,
        version: &str,
        question: Question,
        files: &mut BTreeMap<String, FileDescriptorProto>,
        size: &mut usize,
    ) -> Result<(), Reflection> {
        for bytes in self
            .ask(version, question)
            .await?
            .files
            .unwrap_or_default()
            .file_descriptor_proto
        {
            let mut file = FileDescriptorProto::decode(&*bytes)
                .map_err(|_| Reflection::Failed("the server sent an invalid definition".into()))?;
            file.source_code_info = None;
            if files.contains_key(file.name()) {
                continue;
            }
            *size += file.encoded_len();
            if *size > MAX_LOADED_BYTES {
                return Err(Reflection::Failed(
                    "the service definition exceeds 2 MiB".into(),
                ));
            }
            files.insert(file.name().to_owned(), file);
        }
        Ok(())
    }

    async fn ask(&self, version: &str, question: Question) -> Result<Answer, Reflection> {
        let mut request = Request::new(tokio_stream::iter([Ask {
            host: String::new(),
            question: Some(question),
        }]));
        self.authorize(&mut request);
        let path = format!("grpc.reflection.{version}.ServerReflection/ServerReflectionInfo");
        let mut grpc = self.grpc();
        let answer = async {
            grpc.ready().await.map_err(unready)?;
            let codec = tonic_prost::ProstCodec::<Ask, Answer>::default();
            grpc.streaming(request, route(&path)?, codec)
                .await?
                .into_inner()
                .message()
                .await
        };
        match answer.await {
            Ok(Some(Answer {
                error: Some(error), ..
            })) => Err(Reflection::Failed(clip(&format!(
                "reflection failed: {}",
                error.message
            )))),
            Ok(Some(answer)) => Ok(answer),
            Ok(None) => Err(Reflection::Failed(
                "the server sent no reflection answer".into(),
            )),
            Err(status) if status.code() == Code::Unimplemented => Err(Reflection::Unsupported),
            Err(status) => Err(Reflection::Failed(describe(&status))),
        }
    }
}

pub(super) const PLAINTEXT: &str = "credentials require https://, except for a loopback server";

pub(super) fn may_authenticate(url: &Url) -> bool {
    url.scheme() == "https" || loopback(url)
}

fn loopback(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

/// Names that belong to gRPC or HTTP/2 rather than to the caller.
pub(super) fn reserved(name: &str) -> bool {
    name.starts_with("grpc-")
        || matches!(
            name,
            "te" | "content-type"
                | "content-length"
                | "user-agent"
                | "host"
                | "connection"
                | "keep-alive"
                | "proxy-authorization"
                | "proxy-connection"
                | "transfer-encoding"
                | "upgrade"
        )
}

/// Whether the next call needs a new connection. After a deadline or an oversized
/// response the abandoned stream can stall the calls that follow it.
pub(super) fn needs_new_connection(status: &Status) -> bool {
    status.source().is_some() || matches!(status.code(), Code::DeadlineExceeded | Code::OutOfRange)
}

/// Status text for people. Binary details are never included.
pub(super) fn describe(status: &Status) -> String {
    let code = code_name(status.code());
    if status.code() == Code::DeadlineExceeded {
        let text = match status.message() {
            "" => "no answer before the deadline".into(),
            message => clip(message),
        };
        return format!("{code}: {text}; the outcome is unknown. Check the server before retrying");
    }
    // The request may have arrived before the connection broke.
    if let Some(source) = status.source() {
        return format!(
            "UNAVAILABLE: the connection failed ({}); the outcome is unknown. Check the server before retrying",
            cause(source)
        );
    }
    match status.message() {
        "" => code.into(),
        message => format!("{code}: {}", clip(message)),
    }
}

fn code_name(code: Code) -> &'static str {
    match code {
        Code::Ok => "OK",
        Code::Cancelled => "CANCELLED",
        Code::Unknown => "UNKNOWN",
        Code::InvalidArgument => "INVALID_ARGUMENT",
        Code::DeadlineExceeded => "DEADLINE_EXCEEDED",
        Code::NotFound => "NOT_FOUND",
        Code::AlreadyExists => "ALREADY_EXISTS",
        Code::PermissionDenied => "PERMISSION_DENIED",
        Code::ResourceExhausted => "RESOURCE_EXHAUSTED",
        Code::FailedPrecondition => "FAILED_PRECONDITION",
        Code::Aborted => "ABORTED",
        Code::OutOfRange => "OUT_OF_RANGE",
        Code::Unimplemented => "UNIMPLEMENTED",
        Code::Internal => "INTERNAL",
        Code::Unavailable => "UNAVAILABLE",
        Code::DataLoss => "DATA_LOSS",
        Code::Unauthenticated => "UNAUTHENTICATED",
    }
}

fn cause(error: &(dyn std::error::Error + 'static)) -> String {
    let mut last = error;
    while let Some(next) = last.source() {
        last = next;
    }
    clip(&last.to_string())
}

fn unready(error: tonic::transport::Error) -> Status {
    Status::unavailable(format!("cannot reach the server: {}", cause(&error)))
}

fn route(path: &str) -> Result<http::uri::PathAndQuery, Status> {
    format!("/{path}")
        .parse()
        .map_err(|_| Status::internal("invalid method name"))
}

/// Text metadata as JSON. A repeated name becomes an array.
pub(super) fn metadata_json(metadata: &MetadataMap) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    for entry in metadata.iter() {
        let KeyAndValueRef::Ascii(name, value) = entry else {
            continue;
        };
        if matches!(
            name.as_str(),
            "grpc-status" | "grpc-message" | "grpc-accept-encoding"
        ) {
            continue;
        }
        let value = serde_json::Value::from(String::from_utf8_lossy(value.as_encoded_bytes()));
        match object.get_mut(name.as_str()) {
            None => {
                object.insert(name.to_string(), value);
            }
            Some(serde_json::Value::Array(values)) => values.push(value),
            Some(first) => *first = serde_json::json!([first.take(), value]),
        }
    }
    object.into()
}

struct Dynamic(MessageDescriptor);

impl Codec for Dynamic {
    type Encode = DynamicMessage;
    type Decode = DynamicMessage;
    type Encoder = Dynamic;
    type Decoder = Dynamic;

    fn encoder(&mut self) -> Dynamic {
        Dynamic(self.0.clone())
    }

    fn decoder(&mut self) -> Dynamic {
        Dynamic(self.0.clone())
    }
}

impl Encoder for Dynamic {
    type Item = DynamicMessage;
    type Error = Status;

    fn encode(&mut self, item: DynamicMessage, buffer: &mut EncodeBuf<'_>) -> Result<(), Status> {
        item.encode(buffer)
            .map_err(|_| Status::internal("cannot encode the message"))
    }
}

impl Decoder for Dynamic {
    type Item = DynamicMessage;
    type Error = Status;

    fn decode(&mut self, buffer: &mut DecodeBuf<'_>) -> Result<Option<DynamicMessage>, Status> {
        DynamicMessage::decode(self.0.clone(), buffer)
            .map(Some)
            .map_err(|_| Status::internal("the response does not match the service definition"))
    }
}

enum Reflection {
    Unsupported,
    Failed(String),
}

// The messages of `grpc.reflection.v1` and `v1alpha` have the same wire format.
#[derive(Clone, PartialEq, prost::Message)]
struct Ask {
    #[prost(string, tag = "1")]
    host: String,
    #[prost(oneof = "Question", tags = "3, 4, 7")]
    question: Option<Question>,
}

#[derive(Clone, PartialEq, prost::Oneof)]
enum Question {
    #[prost(string, tag = "3")]
    File(String),
    #[prost(string, tag = "4")]
    Symbol(String),
    #[prost(string, tag = "7")]
    Services(String),
}

#[derive(Clone, PartialEq, prost::Message)]
struct Answer {
    #[prost(message, optional, tag = "4")]
    files: Option<Files>,
    #[prost(message, optional, tag = "6")]
    services: Option<Services>,
    #[prost(message, optional, tag = "7")]
    error: Option<Failure>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct Files {
    #[prost(bytes = "vec", repeated, tag = "1")]
    file_descriptor_proto: Vec<Vec<u8>>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct Services {
    #[prost(message, repeated, tag = "1")]
    service: Vec<Service>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct Service {
    #[prost(string, tag = "1")]
    name: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct Failure {
    #[prost(string, tag = "2")]
    message: String,
}

#[cfg(test)]
pub(super) mod testing {
    //! Server-side counterparts of the private wire types above.
    use super::*;
    use tonic::body::Body;

    pub(in super::super) fn dynamic(
        input: MessageDescriptor,
    ) -> impl Codec<Encode = DynamicMessage, Decode = DynamicMessage> {
        Dynamic(input)
    }

    struct Reflect(Vec<FileDescriptorProto>);

    impl tonic::server::StreamingService<Ask> for Reflect {
        type Response = Answer;
        type ResponseStream =
            Pin<Box<dyn tokio_stream::Stream<Item = Result<Answer, Status>> + Send>>;
        type Future = Pin<
            Box<dyn Future<Output = Result<tonic::Response<Self::ResponseStream>, Status>> + Send>,
        >;

        fn call(&mut self, request: Request<tonic::Streaming<Ask>>) -> Self::Future {
            let files = self.0.clone();
            Box::pin(async move {
                let question = request
                    .into_inner()
                    .message()
                    .await?
                    .unwrap()
                    .question
                    .unwrap();
                // One file per answer, so that the client has to follow the imports.
                let named = |name: &str| {
                    let file = files.iter().find(|file| file.name() == name).unwrap();
                    Answer {
                        files: Some(Files {
                            file_descriptor_proto: vec![file.encode_to_vec()],
                        }),
                        ..Default::default()
                    }
                };
                let answer = match question {
                    Question::Services(_) => Answer {
                        services: Some(Services {
                            service: ["shop.v1.Orders", "grpc.reflection.v1.ServerReflection"]
                                .map(|name| Service { name: name.into() })
                                .into(),
                        }),
                        ..Default::default()
                    },
                    Question::Symbol(_) => named("orders.proto"),
                    Question::File(name) => named(&name),
                };
                let stream: Self::ResponseStream = Box::pin(tokio_stream::iter([Ok(answer)]));
                Ok(tonic::Response::new(stream))
            })
        }
    }

    pub(in super::super) async fn answer_reflection(
        descriptor: &str,
        request: http::Request<Body>,
    ) -> http::Response<Body> {
        let files = definition::decode(descriptor, MAX_LOADED_BYTES).unwrap();
        tonic::server::Grpc::new(tonic_prost::ProstCodec::<Answer, Ask>::default())
            .streaming(Reflect(files), request)
            .await
    }
}
