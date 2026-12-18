//! The tools the server lists to a harness: each input and output carries the definitions it uses and no others.

use bmo_voice::client::VoiceClient;
use bmo_voice::mcp::VoiceServer;
use serde_json::Value;

#[test]
fn each_listed_schema_carries_only_the_definitions_it_uses() {
  let client = VoiceClient::new("http://127.0.0.1:9", None).expect("the client takes the address");
  let tools: Vec<Value> = VoiceServer::new(client)
    .listed()
    .iter()
    .map(|tool| serde_json::to_value(tool).expect("a tool is JSON"))
    .collect();

  assert!(!tools.is_empty());
  assert_definitions_used(&tools);
}

/// Every definition a listed schema carries is reached from outside the definitions, and every reference lands on one.
fn assert_definitions_used(tools: &[Value]) {
  for tool in tools {
    let name = tool["name"].as_str().expect("a tool has a name");

    for side in ["inputSchema", "outputSchema"] {
      let schema = &tool[side];
      let definitions = schema["$defs"].as_object().cloned().unwrap_or_default();
      let mut body = schema.clone();

      body.as_object_mut().expect("a schema is an object").remove("$defs");

      let mut pending = Vec::new();
      let mut reached = std::collections::BTreeSet::new();

      collect_references(&body, &mut pending);

      while let Some(reference) = pending.pop() {
        let key = reference
          .strip_prefix("#/$defs/")
          .unwrap_or_else(|| panic!("{name} {side}: {reference} stands outside the definitions"));
        let definition = definitions
          .get(key)
          .unwrap_or_else(|| panic!("{name} {side}: {reference} has no definition"));

        if reached.insert(key.to_owned()) {
          collect_references(definition, &mut pending);
        }
      }

      let unused: Vec<&String> = definitions.keys().filter(|key| !reached.contains(*key)).collect();

      assert!(unused.is_empty(), "{name} {side} carries definitions it does not use: {unused:?}");
    }
  }
}

fn collect_references(value: &Value, found: &mut Vec<String>) {
  match value {
    Value::Object(object) => {
      if let Some(Value::String(reference)) = object.get("$ref") {
        found.push(reference.clone());
      }
      object.values().for_each(|value| collect_references(value, found));
    }
    Value::Array(values) => values.iter().for_each(|value| collect_references(value, found)),
    _ => {}
  }
}
