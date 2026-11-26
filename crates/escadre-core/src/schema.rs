//! The shape of `escadre.yaml`, used by the validator and the JSON Schema generator.

use escadre_provider::Diagnostic;
use escadre_provider::kit::import::NOT_SHOWN;
use serde_json::{Map, Value as Json, json};

use crate::team::quoted;

#[derive(Clone)]
pub enum Shape {
    /// A whole number.
    Int,
    Str,
    /// `true` or `false`.
    Bool,
    /// A whole number or a string, read as text: a channel, chat or user ID.
    Id,
    /// A string matching `^[a-z_][a-z0-9_.-]{0,31}$`: an SSH user name.
    User,
    List(&'static Shape),
    /// A map with any keys.
    MapOf(&'static Shape),
    /// A map with known keys only.
    Object(&'static [Field]),
    /// A map whose `tag` key (a string) picks the branch that gives the other keys.
    Union(&'static Union),
    /// A map with the keys of exactly one branch: the branch whose first key it has.
    OneOf(&'static [&'static [Field]]),
}

pub struct Union {
    pub tag: &'static str,
    /// Tag value, then that branch's fields, the tag itself included.
    pub branches: &'static [(&'static str, &'static [Field])],
    /// The error for a tag value no branch has.
    pub unknown: fn(&str) -> Diagnostic,
}

pub struct Field {
    pub key: &'static str,
    pub shape: Shape,
    pub required: bool,
}

const fn optional(key: &'static str, shape: Shape) -> Field {
    Field {
        key,
        shape,
        required: false,
    }
}

const fn required(key: &'static str, shape: Shape) -> Field {
    Field {
        key,
        shape,
        required: true,
    }
}

/// `^[a-z_][a-z0-9_.-]{0,31}$`, the pattern `grammar::is_user` matches.
const USER_PATTERN: &str = "^[a-z_][a-z0-9_.-]{0,31}$";

/// Machines over SSH, or a provider account (M6 spec §2.1).
const TARGET: Shape = Shape::OneOf(&[
    &[
        required("hosts", Shape::List(&Shape::Str)),
        optional("user", Shape::User),
        optional("port", Shape::Int),
        optional("identity", Shape::Str),
    ],
    &[required("api_key", Shape::Str)],
]);

const TOOL: Shape = Shape::Object(&[
    optional("command", Shape::Str),
    optional("args", Shape::List(&Shape::Str)),
    optional("env", Shape::MapOf(&Shape::Str)),
    optional("url", Shape::Str),
    optional("headers", Shape::MapOf(&Shape::Str)),
]);

const RIGHTS: Shape = Shape::Object(&[
    optional("allow", Shape::List(&Shape::Str)),
    optional("ask", Shape::List(&Shape::Str)),
    optional("deny", Shape::List(&Shape::Str)),
]);

const AGENT: Shape = Shape::Object(&[
    required("provider", Shape::Str),
    optional("owner", Shape::Str),
    optional("audience", Shape::Str),
    optional("on", Shape::Str),
    required("role", Shape::Str),
    optional("workspace", Shape::Str),
    optional("model", Shape::Str),
    optional("skills", Shape::List(&Shape::Str)),
    optional("tools", Shape::List(&Shape::Str)),
    optional("rights", RIGHTS),
    optional("listens", Shape::List(&Shape::Str)),
    optional("budget", Shape::Str),
]);

/// A channel's keys, in M4 spec §1 order, per type.
const CHANNEL: Shape = Shape::Union(&Union {
    tag: "type",
    branches: &[
        (
            "slack",
            &[
                required("type", Shape::Str),
                required("token", Shape::Str),
                required("app_token", Shape::Str),
                optional("channel", Shape::Str),
                optional("users", Shape::List(&Shape::Id)),
                optional("dm_only", Shape::Bool),
            ],
        ),
        (
            "telegram",
            &[
                required("type", Shape::Str),
                required("token", Shape::Str),
                optional("chats", Shape::List(&Shape::Id)),
                optional("users", Shape::List(&Shape::Id)),
                optional("dm_only", Shape::Bool),
            ],
        ),
    ],
    unknown: |kind| {
        Diagnostic::error(
            "channel/unknown-type",
            format!("unknown channel type \"{kind}\""),
        )
        .with_fix("use slack or telegram")
    },
});

/// Where state lives (M9 spec §2): the keys each backend takes.
const STATE: Shape = Shape::Union(&Union {
    tag: "backend",
    branches: &[
        ("local", &[required("backend", Shape::Str)]),
        (
            "git",
            &[
                required("backend", Shape::Str),
                optional("remote", Shape::Str),
                optional("prefix", Shape::Str),
            ],
        ),
    ],
    unknown: |backend| {
        let message = match quoted(backend) {
            Some(backend) => format!("unknown state backend {backend}"),
            None => format!("unknown state backend {NOT_SHOWN}"),
        };
        Diagnostic::error("state/unknown-backend", message).with_fix("use local or git")
    },
});

/// A person's channel IDs (M9 spec §2).
const PERSON: Shape = Shape::Object(&[
    optional("slack", Shape::Str),
    optional("telegram", Shape::Id),
]);

/// The root of `escadre.yaml`, keys in M9 spec §2 order.
pub const CONFIG: Shape = Shape::Object(&[
    optional("version", Shape::Int),
    optional("state", STATE),
    optional("targets", Shape::MapOf(&TARGET)),
    optional("tools", Shape::MapOf(&TOOL)),
    optional("channels", Shape::MapOf(&CHANNEL)),
    optional("people", Shape::MapOf(&PERSON)),
    required("agents", Shape::MapOf(&AGENT)),
]);

/// JSON Schema draft 2020-12 for `escadre.yaml`.
pub fn config_json_schema() -> Json {
    let mut schema = Map::new();
    schema.insert(
        "$schema".into(),
        json!("https://json-schema.org/draft/2020-12/schema"),
    );
    if let Json::Object(body) = shape_schema(&CONFIG) {
        schema.extend(body);
    }
    Json::Object(schema)
}

fn shape_schema(shape: &Shape) -> Json {
    match shape {
        Shape::Int => json!({ "type": "integer" }),
        Shape::Str => json!({ "type": "string" }),
        Shape::Bool => json!({ "type": "boolean" }),
        Shape::Id => json!({ "type": ["integer", "string"] }),
        Shape::Union(union) => {
            let branches: Vec<Json> = union
                .branches
                .iter()
                .map(|(tag, fields)| {
                    let mut branch = object_schema(fields);
                    if let Some(Json::Object(properties)) = branch.get_mut("properties") {
                        properties.insert(union.tag.into(), json!({ "const": tag }));
                    }
                    branch
                })
                .collect();
            json!({ "oneOf": branches })
        }
        Shape::User => json!({ "type": "string", "pattern": USER_PATTERN }),
        Shape::List(item) => json!({ "type": "array", "items": shape_schema(item) }),
        Shape::MapOf(value) => {
            json!({ "type": "object", "additionalProperties": shape_schema(value) })
        }
        Shape::Object(fields) => object_schema(fields),
        Shape::OneOf(branches) => {
            let branches: Vec<Json> = branches
                .iter()
                .map(|fields| object_schema(fields))
                .collect();
            json!({ "oneOf": branches })
        }
    }
}

fn object_schema(fields: &[Field]) -> Json {
    let properties: Map<String, Json> = fields
        .iter()
        .map(|f| (f.key.to_string(), shape_schema(&f.shape)))
        .collect();
    let required: Vec<&str> = fields
        .iter()
        .filter(|f| f.required)
        .map(|f| f.key)
        .collect();
    let mut object = Map::new();
    object.insert("type".into(), json!("object"));
    object.insert("properties".into(), Json::Object(properties));
    if !required.is_empty() {
        object.insert("required".into(), json!(required));
    }
    object.insert("additionalProperties".into(), json!(false));
    Json::Object(object)
}
