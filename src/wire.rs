//! Every body the voice takes and answers (`docs/boundary-api.md`): the routes answer in these types, the client
//! reads them, the MCP server's tools take and give them, and the OpenAPI document is written from them, so the
//! four never part. The common wire format is bmo-chat's `docs/conventions.md`: camelCase keys, epoch-millisecond
//! times, an error of `code` and `error`, and a page of `items` and `more`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::script::convert::{Change, Left};
pub use crate::script::reading::VoiceName;

/// Every failure: a kebab-case code a caller decides on, and an English sentence it decides nothing on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "Error")]
pub struct WireError {
  pub code: String,
  pub error: String,
}

/// Whether the service can answer, and its version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Health {
  pub ready: bool,
  /// Why it is not ready; null while it is.
  pub reason: Option<String>,
  pub version: String,
}

/// One page of a list: its items, and whether anything stands past the last of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "{T}Page")]
pub struct Page<T> {
  pub items: Vec<T>,
  pub more: bool,
}

/// One event of the service.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Event {
  /// The event number, which only grows.
  pub id: i64,
  /// `synthesis.created`, `synthesis.ended`, `transcription.ended`, `voice.changed`, `briefing.created`,
  /// `briefing.ended`, `briefing.changed` or `briefings.stopped`.
  pub kind: String,
  /// When it happened, in epoch milliseconds.
  pub at: i64,
  /// The member as a GET answers it.
  pub data: Value,
}

/// A reading of the event stream, or a page of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventQuery {
  /// A comma-separated list of the kinds wanted.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub kinds: Option<String>,
  /// The number of the last event read; the events start past it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub after: Option<i64>,
  /// 1 to 1,000; 100 where absent. For a page only.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub limit: Option<u32>,
}

/// A list's cursor and size.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PageQuery {
  /// The name of the last member read; the page starts past it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub after: Option<String>,
  /// 1 to 1,000; 100 where absent.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub limit: Option<u32>,
}

/// One trained voice.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Voice {
  /// The voice's name, its key.
  pub name: String,
  /// The language it speaks, as the language data names it.
  pub language: String,
  /// The checkpoint its weights stand at.
  pub checkpoint: String,
  /// The engine its folder's `voice.toml` names; `voxcpm2` for a folder that names none.
  pub engine: String,
  /// Whether it is spoken: true where its engine is one the voice speaks.
  pub served: bool,
  /// The emotions it may be asked to speak with.
  pub emotions: Vec<String>,
  /// Epoch milliseconds of its last change.
  pub changed_at: i64,
}

/// Where a synthesis stands in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SynthesisState {
  /// Taken in, its spoken words being converted.
  Waiting,
  /// The line is asked of its speech API.
  Speaking,
  /// Its sound stands at `/syntheses/{synthesisId}/sound`.
  Done,
  /// It ended without a sound; its `failure` says why.
  Failed,
  /// Its briefing was stopped before it ended; it has no sound and is never spoken again.
  Stopped,
}

impl SynthesisState {
  /// The state as the wire and the store write it.
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Waiting => "waiting",
      Self::Speaking => "speaking",
      Self::Done => "done",
      Self::Failed => "failed",
      Self::Stopped => "stopped",
    }
  }

  /// The state a word names, or none.
  pub fn parse(word: &str) -> Option<Self> {
    match word {
      "waiting" => Some(Self::Waiting),
      "speaking" => Some(Self::Speaking),
      "done" => Some(Self::Done),
      "failed" => Some(Self::Failed),
      "stopped" => Some(Self::Stopped),
      _ => None,
    }
  }
}

/// One synthesis.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Synthesis {
  pub id: i64,
  pub voice_name: String,
  /// The written words: what people read of the line.
  pub text: String,
  /// The words the voice says (`docs/boundary-api.md`, 「The spoken words」); null until they stand.
  #[serde(default)]
  pub spoken: Option<String>,
  pub emotion: Option<String>,
  /// The caller's key for the line (`docs/boundary-api.md`, 「Syntheses」); null where none was given.
  #[serde(default)]
  pub key: Option<String>,
  /// Who the caller said asks the line, kept as given (`docs/boundary-api.md`, 「Conventions」); null where it named none.
  #[serde(default)]
  pub asked_by: Option<String>,
  pub state: SynthesisState,
  /// What a synthesis that has not ended waits on: its words or its speech API; null once it ended.
  #[serde(default)]
  pub wait: Option<SynthesisWait>,
  /// What it waits on, an English sentence; null once it ended.
  #[serde(default)]
  pub waiting_on: Option<String>,
  /// Why a failed synthesis ended, an English sentence; null on every other.
  #[serde(default)]
  pub failure: Option<String>,
  /// How long its sound runs; null until it is done.
  pub duration_ms: Option<i64>,
  /// Epoch milliseconds its first sound stood and `GET /syntheses/{synthesisId}/sound` began to play it; null until
  /// then.
  #[serde(default)]
  pub sound_at: Option<i64>,
  /// What each stage took up to its first sound; null until then.
  #[serde(default)]
  pub timings: Option<SoundTimings>,
  /// Epoch milliseconds.
  pub created_at: i64,
}

/// What each stage took before a line's first sound, as the speech server and the engine measured them
/// (`docs/boundary-api.md`, 「Syntheses」). A stage the road did not measure is null.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SoundTimings {
  /// The wait for the speech server to take the line up, in milliseconds.
  #[serde(default)]
  pub queue_ms: Option<i64>,
  /// How long the first piece took to read, in milliseconds.
  #[serde(default)]
  pub read_ms: Option<i64>,
  /// How long the first piece took to convert, in milliseconds.
  #[serde(default)]
  pub convert_ms: Option<i64>,
  /// How long the speech server took from taking the line in to its first sound, in milliseconds.
  #[serde(default)]
  pub first_ms: Option<i64>,
  /// How long the engine waited for the card, in milliseconds.
  #[serde(default)]
  pub card_wait_ms: Option<i64>,
  /// How long the node call took to its first sound, in milliseconds.
  #[serde(default)]
  pub node_ms: Option<i64>,
  /// How long the engine took, from asking its speech API to the first sound, in milliseconds.
  #[serde(default)]
  pub asked_ms: Option<i64>,
  /// The device the first piece was read on, `card` or `processor`.
  #[serde(default)]
  pub read_device: Option<String>,
  /// The device the first piece was converted on, `card` or `processor`.
  #[serde(default)]
  pub device: Option<String>,
  /// The node that spoke it.
  #[serde(default)]
  pub node: Option<String>,
}

/// What a synthesis that has not ended waits on (`docs/boundary-api.md`, 「What it waits on」).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SynthesisWait {
  pub on: WaitOn,
  /// Null: a synthesis holds no card of its own.
  pub node: Option<String>,
  /// Null: a synthesis holds no demand of its own.
  pub demand_id: Option<i64>,
  /// Epoch milliseconds of when it began to wait on what it waits on now.
  pub since: i64,
}

/// What kind of thing a synthesis waits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WaitOn {
  /// Its spoken words being converted.
  Words,
  /// A card not yet granted; no synthesis waits on it.
  Demand,
  /// A voice node the line stands on; no synthesis waits on it.
  Node,
  /// The speech API its voice names, asked for the line.
  Speech,
}

impl WaitOn {
  /// The state of a synthesis that waits so: `speaking` on `node` and `speech`, `waiting` on the others.
  pub fn state(self) -> SynthesisState {
    match self {
      Self::Node | Self::Speech => SynthesisState::Speaking,
      Self::Words | Self::Demand => SynthesisState::Waiting,
    }
  }
}

/// A line asked in the shape of OpenAI's `POST /v1/audio/speech`, its field names that shape's own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewSpeech {
  /// A model of the speech server.
  pub model: String,
  /// The voice's name as the model knows it.
  pub voice: String,
  /// The words to say, spoken as given, at most 10,000 characters.
  pub input: String,
  /// `opus`, which an absent one means, or `pcm`.
  #[serde(default)]
  pub response_format: Option<String>,
  /// The name of the passage the line is a sentence of, 1 to 64 characters: a voice that reads carries the lines of
  /// one passage on from each other.
  #[serde(default)]
  pub passage: Option<String>,
}

/// What was heard in a sound (`POST /hearings`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Hearing {
  /// The words heard, empty where the sound holds nothing to hear.
  pub text: String,
  /// The sound's length.
  pub seconds: f64,
  /// What the hearing took, stage by stage.
  pub timings: Value,
  /// Who spoke, where the hearing named a talk and the speaker could be told apart; absent otherwise.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub speaker: Option<Speaker>,
}

/// Who spoke a sound in a talk (`POST /hearings`). Recognising a voice grants nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Speaker {
  /// The key of the registered person the voice is, null where it is nobody's or the sound was not judged.
  pub key: Option<String>,
  /// The number of the unknown voice within the talk, from 1, null where the voice is a registered person's or the
  /// sound was not judged.
  pub unknown: Option<u32>,
  /// The best score against the registered people, null where nobody is registered or the sound was not judged.
  pub score: Option<f32>,
  /// How many different voices the talk has heard so far.
  pub voices: u32,
  /// The number the utterance is learned by (`POST /voiceprints/{key}/learnings`), null where the sound was not judged.
  pub utterance: Option<u64>,
  /// The number of this voice within a live talk, which stays once it is named; null for a sound heard alone.
  pub number: Option<u32>,
  /// Whether no more is to be told of who the voice is.
  pub settled: bool,
  /// Whether the sound is sure enough to be its person's to be added to their print.
  pub sure: bool,
}

/// What a person said in a talk, to be taken into their voice print.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewLearning {
  /// The talk the utterances were heard in.
  pub talk: String,
  /// The numbers the hearings answered for them.
  pub utterances: Vec<u64>,
  /// The version of the consent the person gave, which a print not yet kept is made with.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub consent: Option<String>,
}

/// One person's voice print as it is kept: who, how long they spoke to make it, and when they consented. The print itself
/// is never answered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VoicePrint {
  /// The key the person is kept under.
  pub key: String,
  /// The speaker model the print was made with.
  pub model: String,
  /// How long the sound the print was made from runs, in seconds.
  pub seconds: f64,
  /// When they consented, in epoch milliseconds.
  pub consented_at: i64,
}

/// One class a sound is heard as.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HeardSound {
  /// The class's AudioSet name, in English.
  pub name: String,
  /// The code a screen words it by.
  pub code: String,
  pub score: f32,
}

/// What a hearing stream (`GET /hearing-streams`) tells.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum HearingEvent {
  /// Whether a part is being said: true as one opens; false once every opened part was told or dropped and nobody
  /// speaks.
  Speaking { on: bool },
  /// The words so far of the part being said.
  Partial {
    text: String,
    /// Who the voice now speaking seems to be, absent where it could not be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speaker: Option<Speaker>,
  },
  /// A sound that is no speech, between the samples `from` and `to` of the sound sent over this socket.
  Sound {
    /// A number no part and no other sound of this service holds.
    id: i64,
    from: u64,
    to: u64,
    /// What it sounds like, the likeliest first.
    sounds: Vec<HeardSound>,
  },
  /// No part holds any sound before the sample `to`; told while nobody speaks.
  Quiet { to: u64 },
  /// A part the speaker finished.
  Part {
    /// A number no other part of this service holds.
    id: i64,
    text: String,
    /// Where its sound begins, a sample number of the sound sent over this socket.
    from: u64,
    /// Where its sound ends, the sample the next part begins with.
    to: u64,
    /// Whether the speaker did not sound finished, or speaks on already.
    more: bool,
    /// The silence between the part told before and this one, in milliseconds; absent from the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after_ms: Option<u64>,
    /// How long before this event its speaker stopped speaking, in milliseconds.
    quiet_ms: u64,
    timings: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speaker: Option<Speaker>,
  },
  /// Something of the talk could not be done.
  Failed {
    code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
  },
}

impl HearingEvent {
  pub fn failed(code: &str, reason: String) -> Self {
    Self::Failed {
      code: code.to_owned(),
      reason: Some(reason),
    }
  }
}

/// A line to be said as it is made (`POST /speech-streams`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewSpeechStream {
  /// The voice the line is said in; needed where no `service` is named.
  #[serde(default)]
  pub voice_name: Option<String>,
  /// The written words, at most 10,000 characters.
  pub text: String,
  /// The language they are said in; the one they are written in where absent.
  #[serde(default)]
  pub language: Option<String>,
  /// The name of the passage the line is a sentence of, as `POST /v1/audio/speech` takes it.
  #[serde(default)]
  pub passage: Option<String>,
  /// The registered speech service that says the line, in its own voice.
  #[serde(default)]
  pub service: Option<i64>,
}

/// A registered speech service, or one about to be, to be tried (`POST /speech-services/tests`). With `id`, the
/// fields given stand over that registration's.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpeechServiceTest {
  #[serde(default)]
  pub id: Option<i64>,
  #[serde(default)]
  pub kind: Option<SpeechKind>,
  #[serde(default)]
  pub provider: Option<String>,
  #[serde(default)]
  pub address: Option<String>,
  #[serde(default)]
  pub model: Option<String>,
  #[serde(default)]
  pub voice: Option<String>,
  /// The key to try with; the registration's kept one where absent.
  #[serde(default)]
  pub key: Option<String>,
  /// A hearing's WAV, in base64.
  #[serde(default)]
  pub sound: Option<String>,
  /// What a speech service is asked to say.
  #[serde(default)]
  pub text: Option<String>,
  /// The language heard or said.
  #[serde(default)]
  pub language: Option<String>,
}

/// What a tried service gave.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SpeechServiceTested {
  /// Milliseconds to the words heard, or to the first sound.
  pub ms: u64,
  /// The words heard.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub text: Option<String>,
  /// The line said, a 24 kHz mono 16-bit WAV in base64.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub sound: Option<String>,
}

/// One model of the speech API, in the shape of OpenAI's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Model {
  pub id: String,
  #[serde(default = "model_object")]
  pub object: String,
  #[serde(default)]
  pub owned_by: String,
}

fn model_object() -> String {
  "model".to_owned()
}

/// The speech API's models, in the shape of OpenAI's list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ModelList {
  pub object: String,
  pub data: Vec<Model>,
}

/// A text to speak.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewSynthesis {
  pub voice_name: String,
  /// The written words: what people read of the line, at most 10,000 characters.
  pub text: String,
  /// The words the voice says, at most 30,000 characters and checked; the mechanical conversion of `text` where absent.
  #[serde(default)]
  pub spoken: Option<String>,
  /// The language the line is said in, `ko` or `en`; where absent, the one its written words are in (English where more words hold a Latin letter than Hangul), else the voice's own.
  #[serde(default)]
  pub language: Option<String>,
  /// One of the voice's emotions; the voice's own where absent.
  #[serde(default)]
  pub emotion: Option<String>,
  /// A delivery instruction for the line. A speech API takes none, so it is not used.
  #[serde(default)]
  pub style: Option<String>,
  /// A seed for the line. A speech API takes none, so it is not used.
  #[serde(default)]
  pub seed: Option<i64>,
  /// The caller's key for the line: a second call naming it while its synthesis has not failed answers that one.
  #[serde(default)]
  pub key: Option<String>,
  /// Who asks the line, an opaque name kept with the line as given.
  #[serde(default)]
  pub asked_by: Option<String>,
}

/// One transcription.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Transcription {
  pub id: i64,
  pub language: String,
  /// `waiting`, `running`, `done` or `failed`.
  pub state: String,
  /// What was heard, the files in the order given; null until it is done.
  pub text: Option<String>,
  /// Epoch milliseconds.
  pub created_at: i64,
}

/// Sound files to take down in one language.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewTranscription {
  pub language: String,
  pub files: Vec<String>,
  /// Whether the call is answered once the transcription ends, which closing the call ends at once; answered as it is
  /// taken in otherwise.
  #[serde(default)]
  pub wait: bool,
}

/// One speaker encoding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Encoding {
  pub id: i64,
  /// `done` or `failed`.
  pub state: String,
  /// Epoch milliseconds.
  pub created_at: i64,
}

/// A reference recording to encode.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewEncoding {
  /// The wav to encode.
  pub from_wav: String,
}

/// A text read into a script for the ear.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewScriptReading {
  pub text: String,
  /// The language the text is in; the voice's own where absent.
  #[serde(default)]
  pub language: Option<String>,
}

/// A text as a script for the ear: the whole of it, and its sentences.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScriptReading {
  pub script: String,
  pub sentences: Vec<String>,
}

/// A line's written words to be converted mechanically, with the spoken words its caller wrote for them where it
/// wrote any.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewSpokenConversion {
  /// The written words, read into a script for the ear as a briefing's are.
  pub text: String,
  /// The words the caller would have the voice say, held to the same check a synthesis's are.
  #[serde(default)]
  pub spoken: Option<String>,
  /// The language the line is said in, `ko` or `en`; where absent, the one its written words are in.
  #[serde(default)]
  pub language: Option<String>,
}

/// What the mechanical conversion made of a line and the words the voice would be handed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpokenConversion {
  /// The language the line was converted in.
  pub language: String,
  /// The line as the conversion gave it.
  pub converted: String,
  /// Every word the conversion changed, with the words it put in and the rule that said them.
  pub changed: Vec<Change>,
  /// Every word the conversion left as written, with why.
  pub left: Vec<Left>,
  /// The first thing the check finds in the converted words, null where it finds nothing.
  pub found: Option<String>,
  /// The words the voice is handed: the caller's own where it gave a checked line, else the converted words.
  pub spoken: String,
}

/// One word or phrase the transcriber mishears, and what was said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HearingCorrection {
  /// The words as the transcriber writes them, matched whatever their case; the row's key.
  pub heard: String,
  /// The words that were said.
  pub meant: String,
  /// How many hearings the row has corrected.
  pub hit_count: i64,
  pub created_at: i64,
  /// When it last corrected a hearing; null until it has.
  pub last_hit_at: Option<i64>,
}

/// What was said, set for a misheard word.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewHearingCorrection {
  /// The words that were said, 1 to 64 characters and other than the misheard ones.
  pub meant: String,
}

/// The reading a caller sets for a name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewVoiceName {
  /// What a Korean line says in the spelling's place, without roman letters; empty to leave it as written.
  #[serde(default)]
  pub ko: String,
  /// What an English line says in the spelling's place, without Hangul; empty to leave it as written.
  #[serde(default)]
  pub en: String,
}

/// The speech server on one voice node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VoiceServer {
  /// The node's name, its key.
  pub node_name: String,
  /// `running` where the server answers, `absent` where the node does not.
  pub state: String,
  /// The voices installed on the server, in name order.
  pub voice_names: Vec<String>,
}

/// What a briefing is: a line's gist heard live, a whole line read out on that line, or a line an agent says to a
/// room in its own voice as a voice message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BriefingKind {
  /// A line or two of a line's gist, written to be heard, which a listener plays by itself.
  Summary,
  /// A whole line read out, kept on that line, played only when somebody asks for it.
  Full,
  /// A line an agent says to a room in its own voice, sent there as a voice message, whose line is named once it
  /// went out.
  Speech,
}

impl BriefingKind {
  /// The kind as the wire and the store write it.
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Summary => "summary",
      Self::Full => "full",
      Self::Speech => "speech",
    }
  }

  /// The kind a word names, or none.
  pub fn parse(word: &str) -> Option<Self> {
    match word {
      "summary" => Some(Self::Summary),
      "full" => Some(Self::Full),
      "speech" => Some(Self::Speech),
      _ => None,
    }
  }

  /// Whether a briefing of this kind names its line as it is taken in: a full reading reads a line that stands.
  pub fn names_its_line(self) -> bool {
    match self {
      Self::Full => true,
      Self::Summary | Self::Speech => false,
    }
  }

  /// Whether a briefing of this kind taken in with no line awaits one, which its caller names or lets go later.
  pub fn awaits_a_line(self) -> bool {
    !self.names_its_line()
  }
}

/// One briefing: a line spoken for a room, kept with the room and the line it speaks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Briefing {
  pub id: i64,
  /// The room it was spoken for, as its caller numbers it.
  pub chat_id: i64,
  /// The line it speaks; null while it awaits one.
  pub message_id: Option<i64>,
  pub kind: BriefingKind,
  /// What a listener shows in place of the words; null where none was given.
  pub title: Option<String>,
  /// The voice it is spoken in; null on a briefing the engine did not speak.
  pub voice_name: Option<String>,
  /// What was spoken; null on a briefing the engine did not speak.
  pub text: Option<String>,
  pub emotion: Option<String>,
  /// The synthesis that speaks it; null on a briefing the engine did not speak.
  pub synthesis_id: Option<i64>,
  pub state: SynthesisState,
  /// How long its sound runs; null until it is done.
  pub duration_ms: Option<i64>,
  /// Epoch milliseconds its first sound stood, as its synthesis's; null until then.
  #[serde(default)]
  pub sound_at: Option<i64>,
  /// Why it ended without a sound, its synthesis's own sentence naming where it ended; null on every other.
  pub failure: Option<String>,
  /// Whether a listener plays it by itself.
  pub plays: bool,
  /// Whether it is a summary or a speech still awaiting its line.
  pub awaits_line: bool,
  /// The voice message a briefing from before the engine spoke briefings went out as; null on every other.
  pub voice_message_id: Option<i64>,
  /// Epoch milliseconds.
  pub started_at: Option<i64>,
  /// Epoch milliseconds; null until it ends.
  pub finished_at: Option<i64>,
}

/// An alert sound heard in a line's own sound.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BriefingAlert {
  /// The sound's name in the `[alerts]` table of the voice's `voice.toml`.
  pub sound: String,
  /// How many characters of `spoken`, or of `text` where no `spoken` is given, stand before the words it is heard before.
  pub at: u32,
}

/// A line to speak for a room.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewBriefing {
  pub voice_name: String,
  /// The written words, at most 10,000 characters, read into a script by the engine's reading rules.
  pub text: String,
  /// The words the voice says, at most 30,000 characters and checked; the mechanical conversion of the script where absent.
  #[serde(default)]
  pub spoken: Option<String>,
  /// The language the line is said in, `ko` or `en`; where absent, the one its written words are in (English where more words hold a Latin letter than Hangul), else the voice's own.
  #[serde(default)]
  pub language: Option<String>,
  pub chat_id: i64,
  /// The line it speaks; a summary or a speech may leave it out and await its line, a full reading names it.
  #[serde(default)]
  pub message_id: Option<i64>,
  pub kind: BriefingKind,
  #[serde(default)]
  pub title: Option<String>,
  /// One of the policy's emotions; none where absent.
  #[serde(default)]
  pub emotion: Option<String>,
  /// Whether a listener plays it by itself; true where absent.
  #[serde(default)]
  pub plays: Option<bool>,
  /// The caller's key for the line: a second call naming it while its synthesis has not failed answers that briefing.
  #[serde(default)]
  pub key: Option<String>,
  /// Who asks the line, an opaque name kept with the line as given.
  #[serde(default)]
  pub asked_by: Option<String>,
  /// The registered speech service that says the line, in its own voice, for the person `Owner-Key` names.
  #[serde(default)]
  pub service: Option<i64>,
  /// The alert sounds heard in the line, at most 8; none where absent, and none in a line a registered service says.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub alerts: Vec<BriefingAlert>,
}

/// A page of briefings, narrowed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BriefingQuery {
  /// The room the briefings were spoken for.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub chat_id: Option<i64>,
  /// The line they speak.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub message_id: Option<i64>,
  /// `summary`, `full` or `speech`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub kind: Option<BriefingKind>,
  /// Only the briefings still awaiting their line, or only the others.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub awaits_line: Option<bool>,
  /// The id of the last briefing read; the page starts below it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub after: Option<i64>,
  /// 1 to 1,000; 100 where absent.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub limit: Option<u32>,
}

/// The room and the kind whose briefings are stopped, or none to stop every room's and every kind's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BriefingStop {
  /// The room, as its caller numbers it; every room where absent.
  #[serde(default)]
  pub chat_id: Option<i64>,
  /// The kind; every kind where absent.
  #[serde(default)]
  pub kind: Option<BriefingKind>,
}

/// What a stop came to, told as `briefings.stopped` for the listeners to fall silent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BriefingsStopped {
  /// The room whose briefings were stopped; null for every room.
  pub chat_id: Option<i64>,
  /// The kind of briefing stopped; null for every kind.
  pub kind: Option<BriefingKind>,
  /// The briefings it stopped, oldest first.
  pub briefing_ids: Vec<i64>,
}

/// The line a briefing speaks, or none to let it go without one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BriefingLine {
  pub message_id: Option<i64>,
}

/// What a registered speech service does: hears what is said, or says a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SpeechKind {
  Hearing,
  Speech,
}

impl SpeechKind {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Hearing => "hearing",
      Self::Speech => "speech",
    }
  }

  /// The kind a word names, or none.
  pub fn parse(word: &str) -> Option<Self> {
    match word {
      "hearing" => Some(Self::Hearing),
      "speech" => Some(Self::Speech),
      _ => None,
    }
  }
}

/// One kind a form serves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpeechOffer {
  pub kind: SpeechKind,
  /// The model the form recommends; null where the person writes it.
  pub model: Option<String>,
}

/// A form a speech service is registered by.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpeechProvider {
  /// What a registration names as its `provider`.
  pub key: String,
  pub name: String,
  pub offers: Vec<SpeechOffer>,
  /// The provider's own address; null where the person writes it.
  pub address: Option<String>,
  pub key_needed: bool,
}

/// A registered speech service. A platform service answered to a person carries no `address`, `voice`, `everyone`
/// or `people`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpeechService {
  pub id: i64,
  pub kind: SpeechKind,
  pub provider: String,
  pub label: String,
  pub model: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub address: Option<String>,
  /// The voice a speech service speaks in.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub voice: Option<String>,
  /// Whether everyone may use a platform service.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub everyone: Option<bool>,
  /// The people and units who may use a platform service, `user:<id>` or `unit:<id>`; empty where everyone may.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub people: Option<Vec<String>>,
  /// Whether it is the calling person's own.
  pub mine: bool,
  /// The name its key is kept under among the secrets of whoever registered it.
  pub key_name: String,
  /// Whether a key stands under that name.
  pub key_held: bool,
}

/// A speech service to register. A person's own takes no `everyone` or `people`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewSpeechService {
  pub kind: SpeechKind,
  pub provider: String,
  /// 1 to 64 characters.
  pub label: String,
  pub address: String,
  /// 1 to 128 characters.
  pub model: String,
  /// The voice, 1 to 128 characters; named by a speech service and by no hearing service.
  #[serde(default)]
  pub voice: Option<String>,
  #[serde(default)]
  pub everyone: Option<bool>,
  #[serde(default)]
  pub people: Option<Vec<String>>,
}

/// What to change of a speech service; what is left out stays. Its kind never changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpeechServiceChange {
  #[serde(default)]
  pub provider: Option<String>,
  #[serde(default)]
  pub label: Option<String>,
  #[serde(default)]
  pub address: Option<String>,
  #[serde(default)]
  pub model: Option<String>,
  #[serde(default)]
  pub voice: Option<String>,
  #[serde(default)]
  pub everyone: Option<bool>,
  #[serde(default)]
  pub people: Option<Vec<String>>,
}

/// A list of speech services, narrowed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpeechServiceQuery {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub kind: Option<SpeechKind>,
}

/// What an account's permanent removal would take from the voice, by kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccountCounts {
  pub counts: AccountHeld,
}

/// What an account's permanent removal took from the voice, by kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccountRemoved {
  pub removed: AccountHeld,
}

/// How much the voice keeps of an account's own that goes with the account.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountHeld {
  pub speech_services: u64,
}
