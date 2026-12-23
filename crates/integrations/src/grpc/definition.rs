//! Service definitions: compiled uploads, reflected files and what a node stores.

use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use prost::Message as _;
use prost_reflect::{
    DescriptorPool, DynamicMessage, Kind, MessageDescriptor, MethodDescriptor, SerializeOptions,
    prost_types::{FileDescriptorProto, FileDescriptorSet},
};
use protox::{
    Compiler, Error,
    file::{ChainFileResolver, File, FileResolver, GoogleFileResolver},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const MAX_FILES: usize = 32;
const MAX_UPLOAD_BYTES: usize = 1024 * 1024;
/// A whole definition, before one method is chosen.
pub(super) const MAX_LOADED_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_STORED_BYTES: usize = 256 * 1024;
const MAX_ERROR_CHARS: usize = 2000;

/// Everything an editor needs, so that no client has to parse Protobuf itself.
#[derive(Debug, Serialize, Deserialize)]
pub struct Definition {
    /// Base64 of a compact `FileDescriptorSet`.
    pub descriptor: String,
    pub methods: Vec<Method>,
    /// A starting point for the message of the chosen method.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<Value>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Method {
    /// `package.Service/Method`
    pub name: String,
    /// Streaming methods are listed but cannot be called.
    pub streaming: bool,
}

/// Compiles uploaded `.proto` files. Imports come from the upload or are Google's
/// well-known types, never from disk or a URL.
pub fn compile(files: Vec<(String, String)>) -> Result<Definition, String> {
    if !(1..=MAX_FILES).contains(&files.len()) {
        return Err("upload between 1 and 32 .proto files".into());
    }
    if files.iter().map(|(_, text)| text.len()).sum::<usize>() > MAX_UPLOAD_BYTES {
        return Err("the .proto files exceed 1 MiB".into());
    }
    let sources = import_paths(files)?;
    let names: Vec<_> = sources.keys().cloned().collect();
    let mut resolver = ChainFileResolver::new();
    resolver.add(Uploaded(sources));
    resolver.add(GoogleFileResolver::new());
    let mut compiler = Compiler::with_file_resolver(resolver);
    compiler.include_imports(true).include_source_info(false);
    compiler
        .open_files(names)
        .map_err(|error| describe(&error))?;
    definition(compiler.file_descriptor_set().file, None)
}

/// Reads a definition again, keeping only the files `method` needs.
pub fn select(descriptor: &str, method: Option<&str>) -> Result<Definition, String> {
    definition(decode(descriptor, MAX_LOADED_BYTES)?, method)
}

pub(super) fn definition(
    files: Vec<FileDescriptorProto>,
    method: Option<&str>,
) -> Result<Definition, String> {
    let pool = pool(files)?;
    let mut keep: BTreeSet<String> = pool.files().map(|file| file.name().to_owned()).collect();
    let mut message = None;
    if let Some(name) = method {
        let method = unary(&pool, name)?;
        keep.clear();
        let mut open = vec![method.parent_service().parent_file()];
        while let Some(file) = open.pop() {
            if keep.insert(file.name().to_owned()) {
                open.extend(file.dependencies());
            }
        }
        message = Some(template(&method.input(), 0, &mut 500));
    }
    let mut kept: Vec<_> = pool
        .file_descriptor_protos()
        .filter(|file| keep.contains(file.name()))
        .cloned()
        .map(|mut file| {
            file.source_code_info = None;
            file
        })
        .collect();
    // The same definition is stored the same way, wherever it was loaded from.
    kept.sort_by(|a, b| a.name.cmp(&b.name));
    let set = FileDescriptorSet { file: kept }.encode_to_vec();
    let (limit, label) = match method {
        Some(_) => (MAX_STORED_BYTES, "256 KiB"),
        None => (MAX_LOADED_BYTES, "2 MiB"),
    };
    if set.len() > limit {
        return Err(format!("the service definition exceeds {label}"));
    }
    let mut methods: Vec<_> = pool
        .services()
        .filter(|service| keep.contains(service.parent_file().name()))
        .flat_map(|service| service.methods().collect::<Vec<_>>())
        .map(|method| Method {
            name: path(&method),
            streaming: method.is_client_streaming() || method.is_server_streaming(),
        })
        .collect();
    if methods.is_empty() {
        return Err("the definition contains no gRPC service".into());
    }
    methods.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Definition {
        descriptor: STANDARD.encode(set),
        methods,
        message,
    })
}

/// The method a saved node calls.
pub(super) fn saved(descriptor: &str, method: &str) -> Result<MethodDescriptor, String> {
    unary(&pool(decode(descriptor, MAX_STORED_BYTES)?)?, method)
}

pub(super) fn decode(descriptor: &str, limit: usize) -> Result<Vec<FileDescriptorProto>, String> {
    if descriptor.len() > limit.div_ceil(3) * 4 {
        return Err("the service definition is too large".into());
    }
    let invalid = "the service definition is damaged; load it again";
    let bytes = STANDARD.decode(descriptor).map_err(|_| invalid)?;
    Ok(FileDescriptorSet::decode(&*bytes)
        .map_err(|_| invalid)?
        .file)
}

fn pool(files: Vec<FileDescriptorProto>) -> Result<DescriptorPool, String> {
    let known: BTreeSet<_> = files.iter().map(|file| file.name().to_owned()).collect();
    if let Some(missing) = files
        .iter()
        .flat_map(|file| &file.dependency)
        .find(|name| !known.contains(*name))
    {
        return Err(format!("missing import `{missing}`"));
    }
    DescriptorPool::from_file_descriptor_set(FileDescriptorSet { file: files })
        .map_err(|error| clip(&format!("invalid service definition: {error}")))
}

fn unary(pool: &DescriptorPool, name: &str) -> Result<MethodDescriptor, String> {
    let (service, method) = name
        .split_once('/')
        .ok_or("choose a method, such as orders.v1.Orders/Get")?;
    let method = pool
        .get_service_by_name(service)
        .and_then(|service| service.methods().find(|entry| entry.name() == method))
        .ok_or_else(|| format!("the service definition does not contain `{name}`"))?;
    if method.is_client_streaming() || method.is_server_streaming() {
        return Err(format!(
            "`{name}` is a streaming method; only unary methods can be called"
        ));
    }
    Ok(method)
}

pub(super) fn path(method: &MethodDescriptor) -> String {
    format!("{}/{}", method.parent_service().full_name(), method.name())
}

/// Default values of a message, with nested messages opened a few levels deep.
/// `budget` bounds the fields, because a definition can nest wide messages.
fn template(message: &MessageDescriptor, depth: usize, budget: &mut usize) -> Value {
    let options = SerializeOptions::new().skip_default_fields(false);
    let mut value = DynamicMessage::new(message.clone())
        .serialize_with_options(serde_json::value::Serializer, &options)
        .unwrap_or_else(|_| json!({}));
    if let Value::Object(fields) = &mut value
        && depth < 3
    {
        for field in message.fields() {
            if let Kind::Message(kind) = field.kind()
                && !field.is_list()
                && !field.is_map()
                && field.containing_oneof().is_none()
                && !kind.full_name().starts_with("google.protobuf.")
                && let Some(left) = budget.checked_sub(1 + kind.fields().len())
            {
                *budget = left;
                fields.insert(field.json_name().into(), template(&kind, depth + 1, budget));
            }
        }
    }
    value
}

/// Browsers upload `types.proto` where another file imports `orders/v1/types.proto`.
/// Uses the import path when exactly one import ends with the uploaded name.
fn import_paths(files: Vec<(String, String)>) -> Result<BTreeMap<String, String>, String> {
    let mut imports = BTreeSet::new();
    for (name, text) in &files {
        if !name.ends_with(".proto") {
            return Err(format!("`{}` is not a .proto file", clip(name)));
        }
        let file = File::from_source(name, text).map_err(|error| describe(&error))?;
        imports.extend(file.file_descriptor_proto().dependency.iter().cloned());
    }
    let uploaded: BTreeSet<_> = files.iter().map(|(name, _)| name.clone()).collect();
    let mut sources = BTreeMap::new();
    for (name, text) in files {
        let suffix = format!("/{name}");
        let mut matches = imports
            .iter()
            .filter(|import| import.ends_with(&suffix) && !uploaded.contains(*import));
        let target = match (matches.next(), matches.next()) {
            (Some(import), None) if !imports.contains(&name) => import.clone(),
            _ => name,
        };
        if sources.contains_key(&target) {
            return Err(format!("`{}` was uploaded twice", clip(&target)));
        }
        sources.insert(target, text);
    }
    let google = GoogleFileResolver::new();
    if let Some(missing) = imports
        .iter()
        .find(|name| !sources.contains_key(*name) && google.open_file(name).is_err())
    {
        return Err(format!("missing import `{}`", clip(missing)));
    }
    Ok(sources)
}

struct Uploaded(BTreeMap<String, String>);

impl FileResolver for Uploaded {
    fn open_file(&self, name: &str) -> Result<File, Error> {
        match self.0.get(name) {
            Some(text) => File::from_source(name, text),
            None => Err(Error::file_not_found(name)),
        }
    }
}

fn describe(error: &Error) -> String {
    match error.file() {
        Some(file) => clip(&format!("{file}: {error}")),
        None => clip(&error.to_string()),
    }
}

pub(super) fn clip(text: &str) -> String {
    let mut clipped: String = text.chars().take(MAX_ERROR_CHARS).collect();
    if clipped.len() < text.len() {
        clipped.push('…');
    }
    clipped
}
