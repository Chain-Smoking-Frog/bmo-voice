//! The voice's OpenAPI 3.1 document (`docs/boundary-api.md`, 「The contract」): every route with its parameters,
//! its body, its answer and the codes it can answer, the bodies' schemas written from [`crate::wire`]'s types, the
//! events under `x-events`, the harness plugin under `x-harness` and its tools under `x-tools`, and what the
//! redesign moved out under `x-moved-out`. The repository keeps it as `docs/openapi.json`, which
//! `bmo-voice openapi` prints.

use schemars::JsonSchema;
use schemars::generate::SchemaGenerator;
use serde_json::{Map, Value, json};

use crate::events::KINDS;
use crate::mcp::{ENTRY, MCP, PLUGIN, generator, tools};
use crate::speech::services::{BAD_ANSWER, KEY_REFUSED, OVER_LIMIT, REFUSED, SLOW, UNREACHABLE};
use crate::wire::{
  AccountCounts, AccountRemoved, Briefing, BriefingLine, BriefingQuery, BriefingStop, Encoding, Event,
  EventQuery, Health, Hearing, HearingCorrection, HearingEvent, ModelList, NewBriefing, NewEncoding,
  NewHearingCorrection, NewLearning, NewScriptReading, NewSpeech, NewSpeechService, NewSpeechStream,
  NewSpokenConversion, NewSynthesis, NewTranscription, NewVoiceName, Page, ScriptReading, SpeechProvider,
  SpeechService, SpeechServiceChange, SpeechServiceQuery, SpeechServiceTest, SpeechServiceTested,
  SpokenConversion, Synthesis, Transcription, Voice, VoiceName, VoicePrint, VoiceServer, WireError,
};

/// Where the schemas the routes refer to stand in the document.
const SCHEMAS: &str = "/components/schemas";

const DESCRIPTION: &str = "The voice engine: trained voices, speech synthesis by speech APIs, the engine's own on the voice nodes among them, \
  transcription, speaker encodings and scripts for the ear. A synthesis is answered at once and the sound follows. \
  Bodies are JSON with camelCase keys, times are integers of epoch milliseconds and spans of milliseconds end in \
  Ms. A list is a page, `after` being the last member's name. Every failure is a non-2xx answer whose body is \
  `code` and `error`. The harness plugin's tools, each a thin call of one route, are stated under `x-tools`. \
  A briefing is a line spoken for a room, kept with the room and the line its caller names and told on the event \
  stream for its listeners to play; when one is spoken, and what it says, is its caller's decision.";

/// The path's voice.
fn voice_key() -> Value {
  json!({
    "name": "voiceName",
    "in": "path",
    "required": true,
    "description": "The voice's name.",
    "schema": { "type": "string" },
  })
}

/// The path's synthesis.
fn synthesis_key() -> Value {
  json!({
    "name": "synthesisId",
    "in": "path",
    "required": true,
    "description": "The synthesis's id.",
    "schema": { "type": "integer", "format": "int64" },
  })
}

/// The path's briefing.
fn briefing_key() -> Value {
  json!({
    "name": "briefingId",
    "in": "path",
    "required": true,
    "description": "The briefing's id.",
    "schema": { "type": "integer", "format": "int64" },
  })
}

/// The path's speech service.
fn service_key() -> Value {
  json!({
    "name": "serviceId",
    "in": "path",
    "required": true,
    "description": "The speech service's id.",
    "schema": { "type": "integer", "format": "int64" },
  })
}

/// The path's account.
fn account_key() -> Value {
  json!({
    "name": "account",
    "in": "path",
    "required": true,
    "description": "The account's id.",
    "schema": { "type": "integer", "format": "int64" },
  })
}

/// The path's transcription.
fn transcription_key() -> Value {
  json!({
    "name": "transcriptionId",
    "in": "path",
    "required": true,
    "description": "The transcription's id.",
    "schema": { "type": "integer", "format": "int64" },
  })
}

/// The path's misheard words.
fn heard_key() -> Value {
  json!({
    "name": "heard",
    "in": "path",
    "required": true,
    "description": "The words as the transcriber writes them, matched whatever their case.",
    "schema": { "type": "string" },
  })
}

/// The path's name spelling.
fn written_key() -> Value {
  json!({
    "name": "written",
    "in": "path",
    "required": true,
    "description": "The spelling of a voice name table row, matched whatever its case.",
    "schema": { "type": "string" },
  })
}

/// The path's voice print key.
fn print_key() -> Value {
  json!({
    "name": "key",
    "in": "path",
    "required": true,
    "description": "The key a person's voice print is kept under: 1 to 64 letters, digits and `-_.:`.",
    "schema": { "type": "string" },
  })
}

/// A list's cursor and size.
fn page_params(cursor: &str) -> Vec<Value> {
  vec![
    json!({
      "name": "after",
      "in": "query",
      "required": false,
      "description": cursor,
      "schema": { "type": "string" },
    }),
    json!({
      "name": "limit",
      "in": "query",
      "required": false,
      "description": "1 to 1,000; 100 where absent.",
      "schema": { "type": "integer" },
    }),
  ]
}

/// The query parameters of a query type.
fn query<Query: JsonSchema>(generator: &mut SchemaGenerator) -> Vec<Value> {
  let schema = Query::json_schema(generator).to_value();
  let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
    return Vec::new();
  };

  properties
    .iter()
    .map(|(name, property)| {
      let mut parameter = json!({ "name": name, "in": "query", "required": false, "schema": property });

      if let Some(description) = property.get("description") {
        parameter["description"] = description.clone();
      }

      parameter
    })
    .collect()
}

fn json_answer<T: JsonSchema>(generator: &mut SchemaGenerator) -> Value {
  json!({ "application/json": { "schema": generator.subschema_for::<T>() } })
}

/// What a route is asked with: its path and query parameters, and its body where it takes one.
#[derive(Default)]
struct Asked {
  parameters: Vec<Value>,
  body: Option<Value>,
}

/// `codes`, and every way a call of a registered speech service gives nothing.
fn calling(codes: &[&'static str]) -> Vec<&'static str> {
  let failed = [KEY_REFUSED, OVER_LIMIT, REFUSED, SLOW, UNREACHABLE, BAD_ANSWER];

  codes.iter().copied().chain(failed).collect()
}

/// One operation, its success under `status` with `content`, its failure the document's one error answer.
fn operation(
  id: &str,
  tag: &str,
  summary: &str,
  asked: Asked,
  status: u16,
  content: Value,
  codes: &[&str],
) -> Value {
  let Asked { parameters, body } = asked;
  let mut operation = json!({
    "operationId": id,
    "tags": [tag],
    "summary": summary,
    "responses": {
      status.to_string(): { "description": summary, "content": content },
      "default": { "$ref": "#/components/responses/Error" },
    },
    // Every route refuses a unit's key the same two ways beside its own codes.
    "x-codes": codes.iter().copied().chain(["forbidden", "access-unchecked"]).collect::<Vec<_>>(),
  });

  if !parameters.is_empty() {
    operation["parameters"] = parameters.into();
  }

  if let Some(body) = body {
    operation["requestBody"] =
      json!({ "required": true, "content": { "application/json": { "schema": body } } });
  }

  operation
}

/// The OpenAPI document.
pub fn openapi() -> Value {
  let mut generator = generator(SCHEMAS);
  let error = generator.subschema_for::<WireError>();
  let mut paths: Map<String, Value> = Map::new();
  let mut path = |name: &str, method: &str, operation: Value| {
    paths
      .entry(name.to_owned())
      .or_insert_with(|| json!({}))
      .as_object_mut()
      .expect("a path is an object")
      .insert(method.to_owned(), operation);
  };

  path(
    "/health",
    "get",
    operation(
      "readHealth",
      "health",
      "Readiness and version.",
      Asked::default(),
      200,
      json_answer::<Health>(&mut generator),
      &["unauthorized"],
    ),
  );
  path(
    "/events",
    "get",
    operation(
      "listEvents",
      "events",
      "The service's one event stream (SSE), or a page of it with Accept: application/json.",
      Asked {
        parameters: query::<EventQuery>(&mut generator),
        body: None,
      },
      200,
      json!({
        "text/event-stream": { "schema": { "type": "string", "description": "Server-sent events, each an event." } },
        "application/json": { "schema": generator.subschema_for::<Page<Event>>() },
      }),
      &["unauthorized", "bad-request", "gone"],
    ),
  );
  path(
    "/voices",
    "get",
    operation(
      "listVoices",
      "voices",
      "The trained voices, each with its model and emotions.",
      Asked {
        parameters: page_params("The last voice's name; the page starts past it."),
        body: None,
      },
      200,
      json_answer::<Page<Voice>>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );
  path(
    "/voices/{voiceName}",
    "get",
    operation(
      "readVoice",
      "voices",
      "One voice.",
      Asked {
        parameters: vec![voice_key()],
        body: None,
      },
      200,
      json_answer::<Voice>(&mut generator),
      &["unauthorized", "not-found"],
    ),
  );
  path(
    "/syntheses",
    "post",
    operation(
      "createSynthesis",
      "syntheses",
      "Speak a text in a voice; the synthesis is answered at once and its sound follows.",
      Asked {
        parameters: Vec::new(),
        body: Some(generator.subschema_for::<NewSynthesis>().to_value()),
      },
      201,
      json_answer::<Synthesis>(&mut generator),
      &[
        "unauthorized",
        "bad-request",
        "not-found",
        "retired-voice",
        "unknown-emotion",
        "unconverted-run",
      ],
    ),
  );
  path(
    "/syntheses/{synthesisId}",
    "get",
    operation(
      "readSynthesis",
      "syntheses",
      "One synthesis and its state.",
      Asked {
        parameters: vec![synthesis_key()],
        body: None,
      },
      200,
      json_answer::<Synthesis>(&mut generator),
      &["unauthorized", "not-found"],
    ),
  );
  path(
    "/syntheses/{synthesisId}/sound",
    "get",
    operation(
      "readSynthesisSound",
      "syntheses",
      "A synthesis's sound, OGG/Opus, with Range.",
      Asked {
        parameters: vec![synthesis_key()],
        body: None,
      },
      200,
      json!({
        "application/octet-stream": {
          "schema": { "type": "string", "contentEncoding": "binary" },
        },
      }),
      &["unauthorized", "not-found"],
    ),
  );
  path(
    "/briefings",
    "post",
    operation(
      "createBriefing",
      "briefings",
      "Speak a line for a room, kept with the room and its line; the briefing is answered at once and its sound follows.",
      Asked {
        parameters: Vec::new(),
        body: Some(generator.subschema_for::<NewBriefing>().to_value()),
      },
      201,
      json_answer::<Briefing>(&mut generator),
      &[
        "unauthorized",
        "bad-request",
        "not-found",
        "conflict",
        "retired-voice",
        "unknown-emotion",
        "unconverted-run",
        "service-gone",
        "service-not-allowed",
      ],
    ),
  );
  path(
    "/briefings",
    "get",
    operation(
      "listBriefings",
      "briefings",
      "The briefings, newest first, narrowed by room, line, kind and whether they await their line.",
      Asked {
        parameters: query::<BriefingQuery>(&mut generator),
        body: None,
      },
      200,
      json_answer::<Page<Briefing>>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );
  path(
    "/briefings/stop",
    "post",
    operation(
      "stopBriefings",
      "briefings",
      "Stop every briefing of a room and a kind, or of every room and every kind, that has not ended; each is stopped and told, and the stop is told for the listeners to fall silent.",
      Asked {
        parameters: Vec::new(),
        body: Some(generator.subschema_for::<BriefingStop>().to_value()),
      },
      200,
      json_answer::<Page<Briefing>>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );
  path(
    "/briefings/{briefingId}",
    "get",
    operation(
      "readBriefing",
      "briefings",
      "One briefing and its state.",
      Asked {
        parameters: vec![briefing_key()],
        body: None,
      },
      200,
      json_answer::<Briefing>(&mut generator),
      &["unauthorized", "not-found"],
    ),
  );
  path(
    "/briefings/{briefingId}/line",
    "post",
    operation(
      "nameBriefingLine",
      "briefings",
      "Name the line a summary speaks, or let it go without one.",
      Asked {
        parameters: vec![briefing_key()],
        body: Some(generator.subschema_for::<BriefingLine>().to_value()),
      },
      200,
      json_answer::<Briefing>(&mut generator),
      &["unauthorized", "bad-request", "not-found", "conflict"],
    ),
  );
  path(
    "/briefings/{briefingId}/sound",
    "get",
    operation(
      "readBriefingSound",
      "briefings",
      "A briefing's sound, OGG/Opus, with Range; `audio/wav` while a registered service is saying the line.",
      Asked {
        parameters: vec![briefing_key()],
        body: None,
      },
      200,
      json!({
        "application/octet-stream": {
          "schema": { "type": "string", "contentEncoding": "binary" },
        },
      }),
      &["unauthorized", "not-found"],
    ),
  );
  path(
    "/transcriptions",
    "post",
    operation(
      "createTranscription",
      "transcriptions",
      "Transcribe sound files in a language.",
      Asked {
        parameters: Vec::new(),
        body: Some(generator.subschema_for::<NewTranscription>().to_value()),
      },
      201,
      json_answer::<Transcription>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );
  path(
    "/transcriptions/{transcriptionId}",
    "get",
    operation(
      "readTranscription",
      "transcriptions",
      "One transcription and its words.",
      Asked {
        parameters: vec![transcription_key()],
        body: None,
      },
      200,
      json_answer::<Transcription>(&mut generator),
      &["unauthorized", "not-found"],
    ),
  );
  path(
    "/encodings",
    "post",
    operation(
      "createEncoding",
      "encodings",
      "Encode a reference recording into a speaker encoding.",
      Asked {
        parameters: Vec::new(),
        body: Some(generator.subschema_for::<NewEncoding>().to_value()),
      },
      201,
      json_answer::<Encoding>(&mut generator),
      &["unauthorized", "bad-request", "unreadable-source"],
    ),
  );
  path(
    "/script-readings",
    "post",
    operation(
      "createScriptReading",
      "script-readings",
      "Read a text into a script for the ear.",
      Asked {
        parameters: Vec::new(),
        body: Some(generator.subschema_for::<NewScriptReading>().to_value()),
      },
      200,
      json_answer::<ScriptReading>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );
  path(
    "/spoken-conversions",
    "post",
    operation(
      "createSpokenConversion",
      "spoken-conversions",
      "What the mechanical conversion makes of a line, and the words the voice would be handed.",
      Asked {
        parameters: Vec::new(),
        body: Some(generator.subschema_for::<NewSpokenConversion>().to_value()),
      },
      200,
      json_answer::<SpokenConversion>(&mut generator),
      &["unauthorized", "bad-request", "unconverted-run", "spoken-too-long"],
    ),
  );
  path(
    "/voice-names",
    "get",
    operation(
      "listVoiceNames",
      "voice-names",
      "The voice name table: each spelling and what a Korean and an English line say in its place.",
      Asked {
        parameters: page_params("The last spelling; the page starts past it."),
        body: None,
      },
      200,
      json_answer::<Page<VoiceName>>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );
  path(
    "/voice-names/{written}",
    "put",
    operation(
      "setVoiceName",
      "voice-names",
      "Write the row of a spelling, made where it has none.",
      Asked {
        parameters: vec![written_key()],
        body: Some(generator.subschema_for::<NewVoiceName>().to_value()),
      },
      200,
      json_answer::<VoiceName>(&mut generator),
      &["unauthorized", "bad-request", "refused-reading"],
    ),
  );
  path(
    "/voice-names/{written}",
    "delete",
    operation(
      "removeVoiceName",
      "voice-names",
      "Take the row of a spelling off the table.",
      Asked {
        parameters: vec![written_key()],
        body: None,
      },
      204,
      json!({}),
      &["unauthorized", "not-found"],
    ),
  );
  path(
    "/hearing-corrections",
    "get",
    operation(
      "listHearingCorrections",
      "hearing-corrections",
      "The words the transcriber is known to mishear and what was said.",
      Asked {
        parameters: page_params("The last misheard words; the page starts past them."),
        body: None,
      },
      200,
      json_answer::<Page<HearingCorrection>>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );
  path(
    "/hearing-corrections/{heard}",
    "put",
    operation(
      "setHearingCorrection",
      "hearing-corrections",
      "Write what was said for a misheard word, its row made where it has none.",
      Asked {
        parameters: vec![heard_key()],
        body: Some(generator.subschema_for::<NewHearingCorrection>().to_value()),
      },
      200,
      json_answer::<HearingCorrection>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );
  path(
    "/hearing-corrections/{heard}",
    "delete",
    operation(
      "removeHearingCorrection",
      "hearing-corrections",
      "Take the row of a misheard word off the table.",
      Asked {
        parameters: vec![heard_key()],
        body: None,
      },
      204,
      json!({}),
      &["unauthorized", "not-found"],
    ),
  );
  path(
    "/voice-servers",
    "get",
    operation(
      "listVoiceServers",
      "voice-servers",
      "The speech servers on the voice nodes and the voices each has installed.",
      Asked {
        parameters: page_params("The last node's name; the page starts past it."),
        body: None,
      },
      200,
      json_answer::<Page<VoiceServer>>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );

  let mut hearing = operation(
    "createHearing",
    "speech",
    "What is heard in a spoken utterance, and who spoke it where a talk is named.",
    Asked {
      parameters: vec![
        json!({
          "name": "language",
          "in": "query",
          "required": false,
          "description": "The spoken language's code; detected where absent.",
          "schema": { "type": "string" },
        }),
        json!({
          "name": "talk",
          "in": "query",
          "required": false,
          "description": "The talk the sound is spoken in, a name its caller chooses, 1 to 64 characters; the speaker is told apart only where one is named.",
          "schema": { "type": "string" },
        }),
        json!({
          "name": "service",
          "in": "query",
          "required": false,
          "description": "The registered speech service that hears, for the person `Owner-Key` names.",
          "schema": { "type": "integer", "format": "int64" },
        }),
      ],
      body: None,
    },
    200,
    json_answer::<Hearing>(&mut generator),
    &calling(&["unauthorized", "bad-request", "failed", "service-gone", "service-not-allowed"]),
  );

  hearing["requestBody"] = json!({
    "required": true,
    "content": { "audio/wav": { "schema": { "type": "string", "contentEncoding": "binary" } } },
  });
  path("/hearings", "post", hearing);

  let asked = |name: &str, required: bool, kind: &str, description: &str| {
    json!({ "name": name, "in": "query", "required": required, "description": description,
            "schema": { "type": kind } })
  };
  let mut stream = operation(
    "openHearingStream",
    "speech",
    "A socket a live talk is heard over: unbroken 16 kHz mono 16-bit sound in; whether someone speaks, the words so far, each finished part with who spoke it and each sound that is no speech out.",
    Asked {
      parameters: vec![
        asked("language", true, "string", "The spoken language's code."),
        asked("talk", true, "string", "The talk, a name its caller chooses, 1 to 64 characters."),
        asked(
          "silenceMs",
          true,
          "integer",
          "The silence of a part's voice after which whether it has finished is judged.",
        ),
        asked("patienceMs", true, "integer", "The pause that ends a part whatever it sounds like."),
        asked(
          "service",
          false,
          "integer",
          "The registered speech service that hears, for the person `Owner-Key` names.",
        ),
        asked(
          "expected",
          false,
          "string",
          "The keys of the voices the caller expects, separated by commas.",
        ),
      ],
      body: None,
    },
    101,
    json!({}),
    &calling(&["unauthorized", "bad-request", "failed", "service-gone", "service-not-allowed"]),
  );

  stream["x-messages"] = json!({
    "out": generator.subschema_for::<HearingEvent>(),
  });
  path("/hearing-streams", "get", stream);

  path(
    "/voiceprints/{key}/learnings",
    "post",
    operation(
      "createVoicePrintLearning",
      "speech",
      "Take utterances a talk keeps into a person's voice print, made with their consent where none is kept.",
      Asked {
        parameters: vec![print_key()],
        body: Some(generator.subschema_for::<NewLearning>().to_value()),
      },
      200,
      json_answer::<VoicePrint>(&mut generator),
      &["unauthorized", "bad-request", "not-found", "conflict", "failed"],
    ),
  );
  path(
    "/voiceprints/{key}",
    "get",
    operation(
      "readVoicePrint",
      "speech",
      "Whether a person is registered by voice, and when they consented; the print itself is never answered.",
      Asked {
        parameters: vec![print_key()],
        body: None,
      },
      200,
      json_answer::<VoicePrint>(&mut generator),
      &["unauthorized", "not-found"],
    ),
  );
  path(
    "/voiceprints/{key}",
    "delete",
    operation(
      "deleteVoicePrint",
      "speech",
      "Delete a person's voice print, its copy in memory with it.",
      Asked {
        parameters: vec![print_key()],
        body: None,
      },
      204,
      json!({}),
      &["unauthorized", "not-found"],
    ),
  );
  path(
    "/speech-streams",
    "post",
    operation(
      "createSpeechStream",
      "speech",
      "A written line said in a voice as 24 kHz mono 16-bit samples, from its first sound on.",
      Asked {
        parameters: Vec::new(),
        body: Some(generator.subschema_for::<NewSpeechStream>().to_value()),
      },
      200,
      json!({
        "audio/pcm": {
          "schema": { "type": "string", "contentEncoding": "binary" },
        },
      }),
      &calling(&[
        "unauthorized",
        "bad-request",
        "not-found",
        "retired-voice",
        "failed",
        "spoken-too-long",
        "service-gone",
        "service-not-allowed",
      ]),
    ),
  );
  path(
    "/v1/audio/speech",
    "post",
    operation(
      "createSpeech",
      "speech",
      "A line's sound in the shape of OpenAI's speech API, OGG/Opus or PCM, from its first sound on.",
      Asked {
        parameters: Vec::new(),
        body: Some(generator.subschema_for::<NewSpeech>().to_value()),
      },
      200,
      json!({
        "audio/ogg": {
          "schema": { "type": "string", "contentEncoding": "binary" },
        },
        "audio/pcm": {
          "schema": { "type": "string", "contentEncoding": "binary" },
        },
      }),
      &[
        "unauthorized",
        "bad-request",
        "unsupported-format",
        "unknown-model",
        "not-found",
        "failed",
      ],
    ),
  );
  path(
    "/v1/models",
    "get",
    operation(
      "listModels",
      "speech",
      "The speech API's models: its speech server's.",
      Asked::default(),
      200,
      json_answer::<ModelList>(&mut generator),
      &["unauthorized", "failed"],
    ),
  );

  path(
    "/speech-providers",
    "get",
    operation(
      "listSpeechProviders",
      "speech-services",
      "The forms a speech service is registered by.",
      Asked::default(),
      200,
      json_answer::<Page<SpeechProvider>>(&mut generator),
      &["unauthorized"],
    ),
  );
  path(
    "/speech-services",
    "get",
    operation(
      "listSpeechServices",
      "speech-services",
      "The calling person's speech services and the platform's they may use, or every platform one.",
      Asked {
        parameters: query::<SpeechServiceQuery>(&mut generator),
        body: None,
      },
      200,
      json_answer::<Page<SpeechService>>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );
  path(
    "/speech-services",
    "post",
    operation(
      "createSpeechService",
      "speech-services",
      "Register a speech service, the calling person's own or the platform's.",
      Asked {
        parameters: Vec::new(),
        body: Some(generator.subschema_for::<NewSpeechService>().to_value()),
      },
      201,
      json_answer::<SpeechService>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );
  path(
    "/speech-services/tests",
    "post",
    operation(
      "testSpeechService",
      "speech-services",
      "Try a speech service, registered or about to be, once.",
      Asked {
        parameters: Vec::new(),
        body: Some(generator.subschema_for::<SpeechServiceTest>().to_value()),
      },
      200,
      json_answer::<SpeechServiceTested>(&mut generator),
      &calling(&["unauthorized", "bad-request", "failed", "service-gone"]),
    ),
  );
  path(
    "/speech-services/{serviceId}",
    "patch",
    operation(
      "changeSpeechService",
      "speech-services",
      "Change a speech service of the caller's.",
      Asked {
        parameters: vec![service_key()],
        body: Some(generator.subschema_for::<SpeechServiceChange>().to_value()),
      },
      200,
      json_answer::<SpeechService>(&mut generator),
      &["unauthorized", "bad-request", "service-gone"],
    ),
  );
  path(
    "/speech-services/{serviceId}",
    "delete",
    operation(
      "removeSpeechService",
      "speech-services",
      "Delete a speech service of the caller's.",
      Asked {
        parameters: vec![service_key()],
        body: None,
      },
      204,
      json!({}),
      &["unauthorized", "bad-request", "service-gone"],
    ),
  );
  path(
    "/accounts/{account}/removal",
    "get",
    operation(
      "readAccountRemoval",
      "accounts",
      "What an account's permanent removal would take from the voice.",
      Asked {
        parameters: vec![account_key()],
        body: None,
      },
      200,
      json_answer::<AccountCounts>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );
  path(
    "/accounts/{account}",
    "delete",
    operation(
      "removeAccount",
      "accounts",
      "Delete what the voice keeps of an account's own.",
      Asked {
        parameters: vec![account_key()],
        body: None,
      },
      200,
      json_answer::<AccountRemoved>(&mut generator),
      &["unauthorized", "bad-request"],
    ),
  );

  let x_tools: Vec<Value> = tools()
    .iter()
    .map(|tool| {
      json!({
        "name": tool.name,
        "description": tool.description,
        "input": tool.input(&mut generator),
        "output": tool.output(&mut generator),
        "route": tool.route,
      })
    })
    .collect();
  let responses = json!({
    "Error": {
      "description": "A failure, in the common error shape.",
      "content": { "application/json": { "schema": error } },
    },
  });

  json!({
    "openapi": "3.1.0",
    "info": {
      "title": "bmo-voice",
      "version": env!("CARGO_PKG_VERSION"),
      "description": DESCRIPTION,
    },
    "servers": [{ "url": "/", "description": "the voice service" }],
    "security": [{ "bearer": [] }],
    "x-layer": "upstream",
    "x-stage": 4,
    "x-calls": ["arbiter"],
    "x-harness": { "plugin": PLUGIN, "mcp": MCP, "entry": ENTRY },
    "tags": [
      { "name": "health" },
      { "name": "events" },
      { "name": "voices" },
      { "name": "syntheses" },
      { "name": "briefings" },
      { "name": "transcriptions" },
      { "name": "encodings" },
      { "name": "script-readings" },
      { "name": "voice-servers" },
      { "name": "speech" },
      { "name": "speech-services" },
      { "name": "accounts" },
    ],
    "paths": paths,
    "x-events": KINDS,
    "x-tools": x_tools,
    "x-moved-out": [
      { "route": "GET /settings", "to": "receiver", "why": "The briefing's switches are the receiver's, which decides when a briefing is spoken." },
      { "route": "PATCH /settings", "to": "receiver", "why": "The briefing's switches are the receiver's, which decides when a briefing is spoken." },
    ],
    "components": {
      "schemas": generator.take_definitions(true),
      "responses": responses,
      "securitySchemes": {
        "bearer": {
          "type": "http",
          "scheme": "bearer",
          "description":
            "The service's token, from the caller's own configuration, or a unit's own key holding what the route asks.",
        },
      },
    },
  })
}

/// The document as the repository keeps it: two-space indented JSON with a closing newline.
pub fn openapi_json() -> String {
  let mut text = serde_json::to_string_pretty(&openapi()).unwrap_or_default();

  text.push('\n');
  text
}
