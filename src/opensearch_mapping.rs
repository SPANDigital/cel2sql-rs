//! OpenSearch index mappings as [`Schema`]s (feature `opensearch-mapping`,
//! on by default).
//!
//! An index mapping, as `GET /<index>/_mapping` returns it, becomes a schema
//! for [`Dialect::OpenSearch`](crate::Dialect::OpenSearch), as the Go
//! library's `opensearch` provider and the Python library's
//! `introspect.opensearch` build it:
//!
//! - a scalar field becomes a field whose type is its CEL type name
//!   (`keyword` → `string`, `long` → `int`, `date` → `timestamp`; see
//!   [`opensearch_type_to_cel`]);
//! - an `object` field (or a field with `properties` and no `type`) becomes a
//!   field of type `object` whose [`FieldSchema::schema`] holds its
//!   sub-fields, addressed by dot path (`p.dims.width`);
//! - a `nested` field becomes a repeated field of type `nested` (element type
//!   `nested`) whose schema holds the fields of one nested document, iterated
//!   by comprehensions (`p.variants.exists(v, v.sku == "A")`);
//! - a `flat_object` field is a JSON field.
//!
//! Multi-fields (`fields`) are ignored, fields are listed in name order, and
//! nesting is limited to [`MAX_MAPPING_DEPTH`] levels. Fetching the mapping is
//! left to the caller's HTTP client.
//!
//! ```
//! use cel2sql::opensearch_mapping::schema_from_mapping;
//! use cel2sql::{convert, Dialect, Options};
//!
//! let schema = schema_from_mapping(r#"{"properties": {
//!     "name": {"type": "keyword"},
//!     "variants": {"type": "nested", "properties": {"sku": {"type": "keyword"}}}
//! }}"#).unwrap();
//! let options = Options::new().dialect(Dialect::OpenSearch).schema("p", schema);
//! assert_eq!(
//!     convert(r#"p.variants.exists(v, v.sku == "A")"#, &options).unwrap(),
//!     "nested(p.variants.sku, p.variants) = 'A'"
//! );
//! ```

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::error::Error;
use crate::schema::{FieldSchema, Schema};

/// The deepest `object`/`nested` nesting followed.
pub const MAX_MAPPING_DEPTH: usize = 32;

fn invalid(detail: impl Into<String>) -> Error {
    Error::InvalidSchema(detail.into())
}

/// Whether `name` follows OpenSearch's index naming rules: lower case, not
/// starting with `_`, `-` or `+`, at most 255 characters, and none of
/// `\ / * ? " < > | , # :` or white space (`^[a-z0-9][a-z0-9_.+-]{0,254}$`).
/// Check a name before putting it in a `GET /<index>/_mapping` URL, so that
/// a wildcard or alias pattern never reaches the API.
pub fn is_valid_index_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 255
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b[1..].iter().all(|&c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'.' | b'+' | b'-')
        })
}

/// The CEL type name of an OpenSearch field type: `string`, `int`, `double`,
/// `bool`, `bytes` or `timestamp`, and `dyn` for anything else (an object
/// without known properties, `flat_object`, geo types, ...).
pub fn opensearch_type_to_cel(type_name: &str) -> &'static str {
    match type_name.to_ascii_lowercase().as_str() {
        "keyword" | "text" | "ip" | "constant_keyword" | "wildcard" | "match_only_text"
        | "search_as_you_type" => "string",
        "byte" | "short" | "integer" | "long" | "unsigned_long" => "int",
        "float" | "half_float" | "scaled_float" | "double" => "double",
        "boolean" => "bool",
        "binary" => "bytes",
        "date" | "date_nanos" => "timestamp",
        _ => "dyn",
    }
}

fn decode(json: &str, what: &str) -> Result<Value, Error> {
    if json.trim().is_empty() {
        return Err(invalid(format!("empty {what}")));
    }
    serde_json::from_str(json).map_err(|e| invalid(format!("malformed {what}: {e}")))
}

/// The fields of the `mappings` object of one index, given as JSON:
/// `{"properties": {"name": {"type": "keyword"}, ...}}`. A mapping with no
/// `properties` gives no fields.
///
/// Fails with [`Error::InvalidSchema`] if the mapping is empty, is not a JSON
/// object, or nests deeper than [`MAX_MAPPING_DEPTH`].
pub fn parse_mapping(json: &str) -> Result<Vec<FieldSchema>, Error> {
    mapping_fields(&decode(json, "mapping")?)
}

/// A [`Schema`] built from the `mappings` object of one index; see
/// [`parse_mapping`].
pub fn schema_from_mapping(json: &str) -> Result<Schema, Error> {
    parse_mapping(json).map(Schema::new)
}

/// Schemas from the whole response of `GET /<index>/_mapping`, keyed by
/// index name as the response is: `{"products": {"mappings": {...}}}`.
///
/// Fails with [`Error::InvalidSchema`] if the response is not that shape, or
/// an index has no mapped fields.
pub fn schemas_from_mapping_response(json: &str) -> Result<BTreeMap<String, Schema>, Error> {
    let response = decode(json, "mapping response")?;
    let Value::Object(indices) = response else {
        return Err(invalid("the mapping response is not a JSON object"));
    };
    let mut schemas = BTreeMap::new();
    for (index, entry) in &indices {
        let mappings = entry
            .get("mappings")
            .filter(|m| m.is_object())
            .ok_or_else(|| invalid(format!("index '{index}' has no mappings object")))?;
        let fields = mapping_fields(mappings)?;
        if fields.is_empty() {
            return Err(invalid(format!("index '{index}' has no mapped fields")));
        }
        schemas.insert(index.clone(), Schema::new(fields));
    }
    Ok(schemas)
}

/// The schema of `index` in the response of `GET /<index>/_mapping`. Where
/// `index` is an alias, the response is keyed by the concrete index, and its
/// one entry is taken.
pub fn schema_for_index(response_json: &str, index: &str) -> Result<Schema, Error> {
    let mut schemas = schemas_from_mapping_response(response_json)?;
    if let Some(schema) = schemas.remove(index) {
        return Ok(schema);
    }
    if schemas.len() != 1 {
        return Err(invalid(format!(
            "mapping response for '{index}' contains {} indices",
            schemas.len()
        )));
    }
    Ok(schemas.into_values().next().expect("one schema"))
}

fn mapping_fields(mapping: &Value) -> Result<Vec<FieldSchema>, Error> {
    let Value::Object(mapping) = mapping else {
        return Err(invalid("malformed mapping: expected an object"));
    };
    properties_to_fields(mapping.get("properties"), 0)
}

fn properties_to_fields(props: Option<&Value>, depth: usize) -> Result<Vec<FieldSchema>, Error> {
    if depth > MAX_MAPPING_DEPTH {
        return Err(invalid(format!(
            "mapping nesting exceeds {MAX_MAPPING_DEPTH} levels"
        )));
    }
    let props: &Map<String, Value> = match props {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Object(p)) => p,
        Some(_) => return Err(invalid("malformed mapping: properties is not an object")),
    };
    let mut names: Vec<&String> = props.keys().collect();
    names.sort();
    let mut fields = Vec::with_capacity(names.len());
    for name in names {
        let Value::Object(node) = &props[name] else {
            return Err(invalid(format!(
                "malformed mapping: field '{name}' is not an object"
            )));
        };
        let type_name = match node.get("type") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.to_ascii_lowercase(),
            Some(other) => other.to_string().to_ascii_lowercase(),
        };
        let field = match type_name.as_str() {
            "nested" => {
                let mut f = FieldSchema::new(name.as_str(), "nested")
                    .repeated()
                    .element_type("nested")
                    .with_schema(properties_to_fields(node.get("properties"), depth + 1)?);
                f.dimensions = 1;
                f
            }
            // A field with properties and no explicit type is an object.
            "object" | "" => FieldSchema::new(name.as_str(), "object")
                .with_schema(properties_to_fields(node.get("properties"), depth + 1)?),
            "flat_object" => FieldSchema::new(name.as_str(), "dyn").json(false),
            other => FieldSchema::new(name.as_str(), opensearch_type_to_cel(other)),
        };
        fields.push(field);
    }
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAPPING: &str = r#"{
        "properties": {
            "name": {"type": "keyword", "fields": {"raw": {"type": "text"}}},
            "price": {"type": "scaled_float", "scaling_factor": 100},
            "in_stock": {"type": "boolean"},
            "created": {"type": "date"},
            "attrs": {"type": "flat_object"},
            "dims": {"properties": {"width": {"type": "integer"}, "unit": {"type": "keyword"}}},
            "variants": {"type": "nested", "properties": {"sku": {"type": "keyword"}, "qty": {"type": "long"}}},
            "location": {"type": "geo_point"}
        }
    }"#;

    #[test]
    fn scalars_objects_nested_and_flat_objects() {
        let fields = parse_mapping(MAPPING).unwrap();
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "attrs", "created", "dims", "in_stock", "location", "name", "price", "variants"
            ]
        );
        let schema = Schema::new(fields);
        let field = |n: &str| schema.find_field(n).unwrap();
        assert_eq!(field("name").type_name, "string");
        assert!(field("name").schema.is_empty(), "multi-fields are ignored");
        assert_eq!(field("price").type_name, "double");
        assert_eq!(field("in_stock").type_name, "bool");
        assert_eq!(field("created").type_name, "timestamp");
        assert_eq!(field("location").type_name, "dyn");
        assert!(field("attrs").is_json && !field("attrs").repeated);
        let dims = field("dims");
        assert_eq!(dims.type_name, "object");
        assert!(!dims.repeated);
        assert_eq!(dims.schema[0].name, "unit");
        assert_eq!(dims.schema[1].type_name, "int");
        let variants = field("variants");
        assert!(variants.repeated);
        assert_eq!(variants.dimensions, 1);
        assert_eq!(variants.element_type, "nested");
        assert_eq!(variants.schema.len(), 2);
    }

    #[test]
    fn a_mapping_drives_the_opensearch_dialect() {
        use crate::{Dialect, Options, convert};
        let options = Options::new()
            .dialect(Dialect::OpenSearch)
            .schema("p", schema_from_mapping(MAPPING).unwrap());
        let sql = |cel: &str| convert(cel, &options).unwrap();
        assert_eq!(sql("p.in_stock"), "p.in_stock = true");
        assert_eq!(sql("p.dims.width > 10"), "p.dims.width > 10");
        assert_eq!(
            sql("p.variants.exists(v, v.qty >= 2)"),
            "nested(p.variants.qty, p.variants) >= 2"
        );
    }

    #[test]
    fn bad_mappings_are_invalid_schemas() {
        for bad in [
            "",
            "[]",
            "{",
            r#"{"properties": []}"#,
            r#"{"properties": {"a": 1}}"#,
        ] {
            assert!(
                matches!(parse_mapping(bad), Err(Error::InvalidSchema(_))),
                "{bad}"
            );
        }
        assert!(parse_mapping("{}").unwrap().is_empty());
        let mut deep = String::from(r#"{"type": "keyword"}"#);
        for _ in 0..=MAX_MAPPING_DEPTH + 1 {
            deep = format!(r#"{{"properties": {{"a": {deep}}}}}"#);
        }
        assert!(matches!(parse_mapping(&deep), Err(Error::InvalidSchema(_))));
    }

    #[test]
    fn responses_are_keyed_by_index_and_aliases_resolve() {
        let response = format!(r#"{{"products-v2": {{"mappings": {MAPPING}}}}}"#);
        let schemas = schemas_from_mapping_response(&response).unwrap();
        assert_eq!(schemas.keys().collect::<Vec<_>>(), ["products-v2"]);
        assert_eq!(schema_for_index(&response, "products").unwrap().len(), 8);
        let two = format!(r#"{{"a": {{"mappings": {MAPPING}}}, "b": {{"mappings": {MAPPING}}}}}"#);
        assert!(schema_for_index(&two, "c").is_err());
        assert!(schemas_from_mapping_response(r#"{"a": {"mappings": {}}}"#).is_err());
        assert!(schemas_from_mapping_response(r#"{"a": {}}"#).is_err());
    }

    #[test]
    fn index_names_follow_opensearch_rules() {
        for good in ["products", "logs-2026.12.21", "a+b_c", "0abc"] {
            assert!(is_valid_index_name(good), "{good}");
        }
        for bad in [
            "",
            "_hidden",
            "-x",
            "Upper",
            "a*",
            "a/b",
            "a b",
            &"a".repeat(256),
        ] {
            assert!(!is_valid_index_name(bad), "{bad}");
        }
    }
}
