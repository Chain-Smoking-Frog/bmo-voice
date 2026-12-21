//! The voice's hosted tool (docs/boundary-api.md, 「The hosted tool」): the tool host hands it one call of
//! `voice/servers`, `voice/generate`, `voice/convert`, `voice/reading_set`,
//! `voice/hearing_learn`, `voice/hearings_learned`, `voice/hearing_forget` or `worker/voice_sound`, and it answers which voice nodes stand in the voice
//! node list, whether their servers answer and the voices they hold loaded, makes a sound of any words in any served
//! voice and writes it to a file, says what the mechanical conversion makes of a line, writes a row of the voice name
//! table, writes, reads and takes off the hearing corrections, or writes a finished synthesis's sound to the file its caller names, for a session
//! the shell guard keeps off the engine's port. Both entries that write a sound hold to the caller's own ground on this
//! machine (`ground`, docs/boundary-api.md, 「The hosted tool」), which is why the tool asks the receiver one
//! question of its own.

mod call;
mod convert;
mod generate;
mod ground;
mod hearing;
mod servers;
mod sound;

use serde_json::{Value, json};

pub use call::{Answer, Asked, Content, Handed, PROTOCOL, read_handed};
pub use convert::{
  CONVERT_ENTRY, ConvertAsked, READING_ENTRY, ReadingAsked, conversion_text, convert,
  read_convert_arguments, read_reading_arguments, reading_set,
};
pub use generate::{
  Asked as GenerateAsked, ENTRY as GENERATE_ENTRY, Pace, generate, generate_at, not_spoken,
  read_generate_arguments, written_text,
};
pub use ground::Ground;
pub use hearing::{
  FORGET_ENTRY, LEARN_ENTRY, LEARNED_ENTRY, hearing_forget, hearing_learn, hearings_learned,
  read_forget_arguments, read_learn_arguments, read_learned_arguments,
};
pub use servers::{
  DEPLOY_SETTINGS, client_of, failure_text, listed, servers, servers_text, settings_of_process,
  settings_path,
};
pub use sound::{ENTRY as SOUND_ENTRY, not_finished, not_its_own, read_sound_arguments, sound};

/// The entry that reads the voice servers, by its full name.
pub const ENTRY: &str = "voice/servers";

/// The voice servers entry's arguments read: it takes none, so an empty object, or none at all.
pub fn read_arguments(arguments: &Value) -> Result<(), String> {
  match arguments {
    Value::Null => Ok(()),
    Value::Object(given) if given.is_empty() => Ok(()),
    Value::Object(given) => Err(format!(
      "{ENTRY} takes no arguments, and was given {}",
      given.keys().map(String::as_str).collect::<Vec<_>>().join(", ")
    )),
    other => Err(format!("{ENTRY} takes an empty object of arguments, not {other}")),
  }
}

// The voice's settings and the standing of this call on this machine, or why either does not stand. An entry
// that writes a sound needs both before it asks the engine for anything: where the sound may stand is decided
// by whose account the call acts as, and that is read before any synthesis is taken in.
async fn standing(session: &Value) -> Result<(std::path::PathBuf, Ground), String> {
  let settings = settings_of_process()?;
  let ground = Ground::of(session, &settings).await?;

  Ok((settings, ground))
}

/// What a request is answered with on standard output, or why it is answered with none: a kind the tool
/// does not serve, which the host takes as a failed call.
pub async fn answer(handed: &Handed) -> Result<Value, String> {
  match &handed.asked {
    Asked::Call { entry, arguments } => {
      let answered = match entry.as_str() {
        ENTRY => match read_arguments(arguments) {
          Ok(()) => match settings_of_process() {
            Ok(settings) => servers(&settings).await,
            Err(why) => Answer::error(why),
          },
          Err(why) => Answer::error(why),
        },
        GENERATE_ENTRY => match read_generate_arguments(arguments) {
          Ok(asked) => match standing(&handed.session).await {
            Ok((settings, ground)) => generate(&ground, &settings, &asked).await,
            Err(why) => Answer::error(why),
          },
          Err(why) => Answer::error(why),
        },
        SOUND_ENTRY => match read_sound_arguments(arguments) {
          Ok(asked) => match standing(&handed.session).await {
            Ok((settings, ground)) => sound(&ground, &settings, &asked).await,
            Err(why) => Answer::error(why),
          },
          Err(why) => Answer::error(why),
        },
        CONVERT_ENTRY => match read_convert_arguments(arguments) {
          Ok(asked) => match settings_of_process() {
            Ok(settings) => convert(&settings, &asked).await,
            Err(why) => Answer::error(why),
          },
          Err(why) => Answer::error(why),
        },
        READING_ENTRY => match read_reading_arguments(arguments) {
          Ok(asked) => match settings_of_process() {
            Ok(settings) => reading_set(&settings, &asked).await,
            Err(why) => Answer::error(why),
          },
          Err(why) => Answer::error(why),
        },
        LEARN_ENTRY => match read_learn_arguments(arguments) {
          Ok(asked) => match settings_of_process() {
            Ok(settings) => hearing_learn(&settings, &asked).await,
            Err(why) => Answer::error(why),
          },
          Err(why) => Answer::error(why),
        },
        LEARNED_ENTRY => match read_learned_arguments(arguments) {
          Ok(()) => match settings_of_process() {
            Ok(settings) => hearings_learned(&settings).await,
            Err(why) => Answer::error(why),
          },
          Err(why) => Answer::error(why),
        },
        FORGET_ENTRY => match read_forget_arguments(arguments) {
          Ok(asked) => match settings_of_process() {
            Ok(settings) => hearing_forget(&settings, &asked).await,
            Err(why) => Answer::error(why),
          },
          Err(why) => Answer::error(why),
        },
        other => Answer::error(format!(
          "this tool answers {ENTRY}, {GENERATE_ENTRY}, {CONVERT_ENTRY}, {READING_ENTRY}, {LEARN_ENTRY}, {LEARNED_ENTRY}, \
           {FORGET_ENTRY} and {SOUND_ENTRY}, not {other}"
        )),
      };

      serde_json::to_value(answered).map_err(|why| why.to_string())
    }
    Asked::ResourcesList => Ok(json!({ "resources": [] })),
    Asked::ResourcesRead { .. } => Ok(json!({ "error": "this tool serves no resources" })),
    Asked::Other => Err("this tool answers a call and the resources kinds, and no other".to_owned()),
  }
}
