//! Golden shapes of complete serializer outputs. Keep the version (including embedded
//! capabilities) and mode verbatim. Arrays retain each distinct element shape, so a
//! heterogeneous array cannot hide a missing field behind its first element.
use serde_json::Value;

fn shape(value: &Value) -> Value {
	match value {
		Value::Object(fields) => fields
			.iter()
			.map(|(name, value)| {
				let field = match name.as_str() {
					"schema_version" | "mode" => value.clone(),
					_ => shape(value),
				};
				(name.clone(), field)
			})
			.collect(),
		Value::Array(items) => {
			let mut shapes: Vec<_> = items.iter().map(shape).collect();
			shapes.sort_by_cached_key(Value::to_string);
			shapes.dedup();
			Value::Array(shapes)
		}
		Value::Null => "null".into(),
		Value::Bool(_) => "boolean".into(),
		Value::Number(n) if n.is_f64() => "number".into(),
		Value::Number(_) => "integer".into(),
		Value::String(_) => "string".into(),
	}
}

#[track_caller]
pub(crate) fn assert_contract(document: &Value, name: &str, snapshot: &str) {
	let actual = shape(document);
	let expected: Value = serde_json::from_str(snapshot).unwrap();
	assert!(
		actual == expected,
		"{name} JSON contract changed. Bump SCHEMA_VERSION for removed, retyped or redefined fields and update the snapshot. For additive fields update only the snapshot.\n{actual:#}"
	);
}
