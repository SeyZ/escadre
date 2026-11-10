//! The shape of `escadre.yaml`, used by the validator and the JSON Schema generator.

use serde_json::{Map, Value as Json, json};

pub enum Shape {
    /// A whole number.
    Int,
    Str,
    List(&'static Shape),
    /// A map with any keys.
    MapOf(&'static Shape),
    /// A map with known keys only.
    Object(&'static [Field]),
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
    required("role", Shape::Str),
    optional("workspace", Shape::Str),
    optional("model", Shape::Str),
    optional("skills", Shape::List(&Shape::Str)),
    optional("tools", Shape::List(&Shape::Str)),
    optional("rights", RIGHTS),
    optional("budget", Shape::Str),
]);

/// The root of `escadre.yaml`. `schema.json` lists the keys in this order.
pub const CONFIG: Shape = Shape::Object(&[
    optional("version", Shape::Int),
    optional("tools", Shape::MapOf(&TOOL)),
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
        Shape::List(item) => json!({ "type": "array", "items": shape_schema(item) }),
        Shape::MapOf(value) => {
            json!({ "type": "object", "additionalProperties": shape_schema(value) })
        }
        Shape::Object(fields) => {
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
    }
}
