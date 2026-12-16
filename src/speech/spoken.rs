//! A line's spoken words derived from its written words (`docs/boundary-api.md`, 「How the engine derives the spoken
//! words」): the mechanical conversion (`docs/voice-plan.md`, 「The mechanical conversion」) runs first, with the whole
//! voice name table read for the line, and where it settles every word and its own words pass the check they are the
//! spoken words and no model is asked at all. Any other line goes to a model on a slot of agency's co-worker pool: the
//! review is handed the script, the converted line and the two lists of what the conversion changed and left, never
//! the table, and answers only its corrections, which are put into the line and held to the check. An answer that fails is
//! asked again, as is every refusal and every silence on the way and every slot the pool holds back: a held slot tells
//! what holds it, and one held past its try's span fails that try, each wait longer than the one before,
//! until the policy's count of tries is spent. A road that refuses the very same cause on try after try is given up
//! on as soon as that count of repeats is spent, its own count standing under the tries. The readings the model
//! chose for names the table did not hold are written into it.

use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use crate::context::{Clocks, Context};
use crate::script::convert::{self, Converted, Reason};
use crate::script::reading::{Language, VoiceName, is_identifier};
use crate::script::unconverted::{Finding, found, found_in_reading};
use crate::script::words::Unfilled;
use crate::store::syntheses::{Correction, SpokenFrom};
use crate::store::voices;
use crate::units::UnitError;
use crate::units::agency::{Agency, ResumeAsk, SendAsk, Sent, Slot, SlotAsk};

/// What the derivation's model is told, its system prompt.
const INSTRUCTIONS: &str = include_str!("../../prompts/spoken-words.md");

/// How a derivation stands as it begins, and each time it is asked again.
pub const DERIVING: &str = "the spoken words are being derived";

/// The most characters of spoken words a line holds, a caller's and a derived one's alike (docs/boundary-api.md,
/// 「Syntheses」): the line a voice server is handed whole.
pub const MOST_SPOKEN: usize = 30_000;

/// The source label a slot is asked under, the caller's own.
const SOURCE: &str = "voice";

/// How often a slot still waiting in its line, or a session still busy, is asked again: the pace a derivation's own
/// pacing keeps by default (`crate::context::Clocks`).
pub const LOOK_AGAIN: Duration = Duration::from_secs(2);

/// The answer the review is asked for: its corrections alone, each the word of the converted line it reads otherwise
/// and the word to say in its place (`docs/boundary-api.md`, 「How the engine derives the spoken words」).
#[derive(Debug, Deserialize)]
struct Answer {
  #[serde(default)]
  corrections: Vec<Correction>,
}

/// What an answer came to: the line its corrections give, and the corrections themselves, kept with the line's record
/// and read against the conversion for the names the table is to hold.
struct Mended {
  words: String,
  corrections: Vec<Correction>,
}

/// What the mechanical conversion gave for a line, its rows read from the table for it
/// (`docs/voice-plan.md`, 「The mechanical conversion」). The one place a road asks what a line's words are said as. A
/// table that will not answer is answered so, and the line is asked again as every other wait is; a template of the
/// language's data file that does not fill is answered as its own failure, which no asking again mends.
pub async fn converted(
  context: &Context,
  language: Language,
  text: &str,
) -> Result<Converted, NotConverted> {
  let names = voices::said_names(&context.db)
    .await
    .map_err(|why| NotConverted::Table(format!("the voice name table was not read: {why}")))?;

  convert::convert(text, language, &names).map_err(NotConverted::Unfilled)
}

/// Why a line was not converted.
pub enum NotConverted {
  /// The voice name table did not answer.
  Table(String),
  /// A template of the language's data file does not fill.
  Unfilled(Unfilled),
}

/// The words a line is spoken with where the conversion settled it whole (`docs/boundary-api.md`, 「The spoken
/// words」): its converted words, where it left no word, they pass the same check a review's answer stands to, and
/// they stand within the bound every line's spoken words are held to. None where a model must be asked: a word the
/// rules could not settle is left in them, or they hold something no voice says. A template the check names a reading
/// with that does not fill is an error.
pub fn settled(conversion: &Converted, language: Language) -> Result<Option<&str>, Unfilled> {
  let words = conversion.line.trim();

  if !conversion.left.is_empty() || words.chars().count() > MOST_SPOKEN {
    return Ok(None);
  }

  Ok(found(&conversion.line, words, language)?.is_none().then_some(words))
}

/// A line's spoken words as its derivation ended: what the conversion gave, the words the voice is handed, what the
/// review answered for them where it was asked, and the stage those words came from (`docs/store.md`,
/// `voice_syntheses`).
pub struct Derived {
  pub conversion: Converted,
  pub words: String,
  pub corrected: Vec<Correction>,
  pub from: SpokenFrom,
}

/// Why a derivation gave no spoken words: the sentence its synthesis's `failure` keeps, what the check last refused
/// where an answer of the review's was what failed, and the conversion it got as far as.
pub struct GivenUp {
  pub conversion: Option<Converted>,
  pub why: String,
  pub found: Option<String>,
}

// Why one try gave no spoken words.
enum Missed {
  // The road would not carry the try: it answered and refused, its send ended with no answer, or no agency is named.
  // The road answered, so its own words say whether the next try would go any differently.
  Stopped(String),
  // The try is waited on: agency answered nothing at all, or the pool's line has not let the slot in. What holds it
  // may say nothing new while it holds, and the pacing's count of tries is what bounds the wait.
  Waiting(String),
  // The model answered, and its answer did not read or failed the check.
  Answer(String),
}

impl Missed {
  // The cause a repeat is counted on: what the road itself said, where asking it again asks a road that has already
  // refused this work. `None` where the try is only being waited on, or where it is the model's answer that did not
  // stand.
  fn refused_cause(&self) -> Option<&str> {
    match self {
      Self::Stopped(why) => Some(why),
      Self::Waiting(_) | Self::Answer(_) => None,
    }
  }

  /// How a try that met `why` from agency on its way failed: a wait where agency answered nothing at all, and the
  /// road's own refusal `said` wherever it answered.
  fn on_the_way(why: &UnitError, said: impl Into<String>) -> Self {
    match answered_nothing(why) {
      true => Self::Waiting(said.into()),
      false => Self::Stopped(said.into()),
    }
  }
}

// Whether `why` is agency answering nothing at all: it could not be reached, or a gateway carried nothing. Such a
// try reached no road, so nothing about the road is settled and the try is waited on wherever on the way it met it;
// the same answers are what a slot waiting in the line is asked again about (`admitted`).
fn answered_nothing(why: &UnitError) -> bool {
  matches!(
    why,
    UnitError::Unreached { .. }
      | UnitError::Refused {
        status: 502 | 503,
        ..
      }
  )
}

impl Language {
  /// The language's name as the derivation's model is told it.
  fn named(self) -> &'static str {
    match self {
      Self::Ko => "Korean",
      Self::En => "English",
    }
  }
}

/// How the tries of one line's derivation are paced (`docs/boundary-api.md`, 「The clocks」): the span of the first
/// try, doubled after each one after it up to the longest, which is both how long that try may wait in the pool's
/// line for a slot and the wait after it once it has failed, how many tries fail before the line does, and how many
/// tries running the road's own same refusal is asked again before the line is given up on.
#[derive(Clone, Copy, Debug)]
pub struct Pacing {
  /// The wait after the first try that failed.
  pub first_wait: Duration,
  /// The longest wait between two tries.
  pub longest_wait: Duration,
  /// How many tries fail before the line does.
  pub tries: u32,
  /// How many tries running the same refusal of the road gives the line up before its tries are spent.
  pub same_cause_tries: u32,
  /// How often the pool is asked again whether a waiting slot is let in.
  pub ask_again: Duration,
}

impl Pacing {
  /// The wait after the `failed`th try that failed, counted from one.
  pub fn wait_after(&self, failed: u32) -> Duration {
    let doubled = self.first_wait.saturating_mul(2_u32.saturating_pow(failed.saturating_sub(1)));

    doubled.min(self.longest_wait)
  }
}

/// The words a line is spoken with where its caller gave none (`docs/boundary-api.md`, 「How the engine derives the
/// spoken words」). `conversion` is the one the line was taken in with, where it had one: a line taken in while the
/// name table would not answer, and a line an earlier process left, are converted here instead, asked again as every
/// other wait is. Where the conversion settles the line, its own words are answered and no model is asked; every other
/// line is put to the review on a slot asked for `asker` until its words stand, or the pacing's tries are spent, or the
/// road's own same refusal is spent. `told` is handed an English sentence each time how the derivation stands changes.
pub async fn derived(
  context: &Context,
  id: i64,
  language: Language,
  text: &str,
  conversion: Option<Converted>,
  asker: Option<&str>,
  told: &mut (dyn FnMut(&str) + Send),
) -> Result<Derived, GivenUp> {
  const NOT_CONVERTED: &str = "the line's words have not been converted yet";
  let pacing = context.clocks.spoken;
  let drawn = rand::random::<u32>();
  let mut conversion = conversion.map_or_else(|| Err(NOT_CONVERTED.to_owned()), Ok);
  let mut failed: Option<Finding> = None;
  let mut held: Option<Held> = None;
  let mut refused = Refused::default();
  let mut tried = 0;

  loop {
    tried += 1;

    // The line's rows are read once for it, so every try hands the model the one converted line and holds its answer
    // to that same line. A store that would not answer is read again by the next try, which waits as a try that met
    // agency silent does.
    if conversion.is_err() {
      match converted(context, language, text).await {
        Ok(made) => conversion = Ok(made),
        Err(NotConverted::Table(why)) => conversion = Err(why),
        Err(NotConverted::Unfilled(why)) => return Err(unfilled(None, &why)),
      }
    }

    // Where the conversion settled every word of the line, its words are the spoken words, and the line never reaches
    // a model or the pool at all.
    if let Ok(held) = &conversion {
      match settled(held, language) {
        Ok(Some(words)) => {
          return Ok(Derived {
            conversion: held.clone(),
            words: words.to_owned(),
            corrected: vec![],
            from: SpokenFrom::Code,
          });
        }
        Ok(None) => {}
        Err(why) => return Err(unfilled(Some(held.clone()), &why)),
      }
    }

    told(DERIVING);

    let missed = match (&conversion, context.units.agency.as_ref()) {
      (Err(why), _) => Missed::Waiting(why.clone()),
      (Ok(_), None) => {
        Missed::Stopped("no agency is named in the settings, so no spoken words can be derived".to_owned())
      }
      (Ok(basis), Some(agency)) => {
        let standing = match held.take() {
          Some(standing) => Ok(standing),
          None => {
            let mut waiting = |why: &str| {
              told(&format!("try {tried} of {} waits in the role's line for a slot: {why}", pacing.tries))
            };

            stand(context, agency, id, asker, pacing, tried, &mut waiting).await
          }
        };

        match standing {
          Err(missed) => missed,
          Ok(standing) => {
            let send = Try {
              name: format!("voice-synthesis-{id}-spoken-{drawn:08x}-{tried}"),
              language,
              script: text,
              conversion: basis,
              failed: failed.as_ref(),
            };

            match tried_once(context, agency, standing, &send).await {
              Came::Spoken(mended) => {
                return Ok(Derived {
                  conversion: basis.clone(),
                  words: mended.words,
                  corrected: mended.corrections,
                  from: SpokenFrom::Review,
                });
              }
              Came::Unfilled(why) => {
                give_the_line_up(context, held.take()).await;

                return Err(unfilled(Some(basis.clone()), &why));
              }
              Came::Missed(missed, kept, unconverted) => {
                held = kept;

                if unconverted.is_some() {
                  failed = unconverted;
                }

                missed
              }
            }
          }
        }
      }
    };
    let why = missed.to_string();
    let running = refused.record(&missed);

    if tried >= pacing.tries {
      give_the_line_up(context, held.take()).await;

      return Err(GivenUp {
        conversion: conversion.ok(),
        why: format!("its spoken words did not stand after {tried} tries: {why}"),
        found: failed.map(|found| found.to_string()),
      });
    }

    // The road answered, and answered the same way as the tries before it: it has refused this line, and waiting
    // out the rest of its tries asks it nothing new.
    if running >= pacing.same_cause_tries {
      give_the_line_up(context, held.take()).await;

      return Err(GivenUp {
        conversion: conversion.ok(),
        why: format!(
          "its spoken words did not stand after {tried} tries: {why}; the road refused the same cause on {running} \
           tries running, so the rest of its tries were not asked"
        ),
        found: failed.map(|found| found.to_string()),
      });
    }

    let wait = pacing.wait_after(tried);

    told(&format!("{why}; try {tried} of {}, asked again in {} s", pacing.tries, wait.as_secs()));
    context.clocks.until(context.clocks.now() + wait).await;
  }
}

// A derivation that stops at once because a template of the language's data file does not fill, which asking again
// does not mend.
fn unfilled(conversion: Option<Converted>, why: &Unfilled) -> GivenUp {
  GivenUp {
    conversion,
    why: format!("the spoken words could not be derived: {why}"),
    found: None,
  }
}

/// How many tries running the road has refused with the one sentence it last gave. Every other ending of a try —
/// the road's different words, a wait, an answer of the model's — begins the count again from one.
#[derive(Default)]
struct Refused {
  cause: Option<String>,
  running: u32,
}

impl Refused {
  /// What this try leaves: how many tries running the road has refused one cause, or nought where the try waited or
  /// where it was the model's answer that did not stand.
  fn record(&mut self, missed: &Missed) -> u32 {
    let Some(cause) = missed.refused_cause() else {
      *self = Self::default();

      return 0;
    };

    let running = match &self.cause {
      Some(last) if last == cause => self.running + 1,
      _ => 1,
    };
    self.cause = Some(cause.to_owned());
    self.running = running;

    running
  }
}

// A derivation given up on: everything its last try holds of agency given back.
async fn give_the_line_up(context: &Context, standing: Option<Held>) {
  if let (Some(agency), Some(standing)) = (context.units.agency.as_ref(), standing) {
    release(agency, standing, "failed").await;
  }
}

// One try's send: the run name it goes out under, which no other try carries, so a stop put to one refuses no other;
// the script and the line as the mechanical conversion gave it, the same words every try of it hands and checks
// against; and what its prompt hands over.
struct Try<'a> {
  name: String,
  language: Language,
  script: &'a str,
  conversion: &'a Converted,
  failed: Option<&'a Finding>,
}

// What one try on a standing session came to: the line the review's answer gave, or why the try missed, with the
// session to try again on where it still stands and the word a failed answer stopped at.
enum Came {
  Spoken(Mended),
  Missed(Missed, Option<Held>, Option<Finding>),
  Unfilled(Unfilled),
}

// One try on a session that stands: the words kept and the session given back once they stand, a session agency no
// longer holds, or whose send ended with no answer, given up.
async fn tried_once(context: &Context, agency: &Agency, standing: Held, send: &Try<'_>) -> Came {
  match one_try(agency, &standing, send).await {
    // A send that ended with no answer leaves a session nothing is read from: the road refused to carry the try,
    // its session is given up, and the next try stands a new one.
    Ok(Tried::Ended(how)) => {
      release(agency, standing, "failed").await;

      Came::Missed(Missed::Stopped(how), None, None)
    }
    Ok(Tried::Answered(answer)) => match answer {
      Ok(mended) => {
        release(agency, standing, "answered").await;

        match keep_names(context, send.language, send.conversion, &mended.corrections).await {
          Ok(()) => Came::Spoken(mended),
          Err(why) => Came::Unfilled(why),
        }
      }
      Err(Refusal::Unfilled(why)) => {
        release(agency, standing, "failed").await;

        Came::Unfilled(why)
      }
      Err(Refusal::Unread(why)) => Came::Missed(Missed::Answer(why), Some(standing), None),
      Err(Refusal::Unconverted(found)) => {
        Came::Missed(Missed::Answer(found.to_string()), Some(standing), Some(found))
      }
    },
    Err(why) => {
      let missed = Missed::on_the_way(&why, format!("the send did not answer: {why}"));
      // A slot or a session agency no longer holds is given up, and the next try stands a new one.
      let gone = matches!(
        why,
        UnitError::Refused {
          status: 404 | 409 | 410,
          ..
        }
      );

      if gone {
        release(agency, standing, "failed").await;

        Came::Missed(missed, None, None)
      } else {
        Came::Missed(missed, Some(standing), None)
      }
    }
  }
}

impl std::fmt::Display for Missed {
  fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Stopped(why) | Self::Waiting(why) => {
        write!(out, "the spoken words could not be derived: {why}")
      }
      Self::Answer(why) => write!(out, "the derived spoken words did not stand: {why}"),
    }
  }
}

/// A slot let in and the role's session started on it, which every try of one line's derivation is a send in.
struct Held {
  slot: Slot,
  session: String,
}

// What one try came to: the line its answer gave, read, put together and held to the check, or how a send that wrote
// none ended.
enum Tried {
  Answered(Result<Mended, Refusal>),
  Ended(String),
}

// Why an answer was not taken.
enum Refusal {
  Unread(String),
  Unconverted(Finding),
  Unfilled(Unfilled),
}

impl From<Unfilled> for Refusal {
  fn from(why: Unfilled) -> Self {
    Self::Unfilled(why)
  }
}

impl Refusal {
  // The sentence a refusal is told in.
  fn told(self) -> String {
    match self {
      Self::Unread(why) => why,
      Self::Unconverted(found) => found.to_string(),
      Self::Unfilled(why) => why.to_string(),
    }
  }
}

// The line a review's answer gives: every correction put in place of each word of the converted line that stands as
// the word it names, and nothing else changed. A correction names a word the conversion left or a word it wrote, and
// no other: the script's own words are not the review's to rewrite (`docs/boundary-api.md`, 「How the engine derives
// the spoken words」). Each word answered for is held to the rule a row's reading stands to, so it says the figures of
// the word it replaces as those figures are read and holds nothing a voice cannot say.
fn mended(
  conversion: &Converted,
  corrections: &[Correction],
  language: Language,
) -> Result<String, Refusal> {
  let mut line = conversion.line.clone();

  for correction in corrections {
    let written = correction.written.trim();
    let said = correction.said.trim();

    if !touched(conversion, written) {
      return Err(Refusal::Unread(format!(
        "the correction names \"{written}\", which the conversion left and wrote neither"
      )));
    }

    // What the word was written as in the script is what the reading must say: for a word the conversion wrote, its
    // own spelling or figure, and for a word it left, the word itself.
    if !said.is_empty()
      && let Some(found) = found_in_reading(answered_as(conversion, written), said, language)?
    {
      return Err(Refusal::Unconverted(found));
    }

    line = match mended_word(&line, written, said) {
      Some(line) => line,
      None => {
        return Err(Refusal::Unread(format!(
          "the correction names \"{written}\", which no word of the line stands as"
        )));
      }
    };
  }

  Ok(line.trim().to_owned())
}

// The line with every word standing as `written` answered as `said`, which is empty where the word is left out: none
// where no word of the line stands so. What is not a word of the line is left exactly as it stands, spaces included.
fn mended_word(line: &str, written: &str, said: &str) -> Option<String> {
  let mut out = String::new();
  let mut held = false;

  for part in line.split_inclusive(char::is_whitespace) {
    let word = part.trim_end();
    let stood_on = &part[word.len()..];

    if word == written {
      held = true;
      out.push_str(said);
    } else {
      out.push_str(word);
    }

    out.push_str(stood_on);
  }

  held.then_some(out)
}

// Whether the conversion left this word, or wrote it: a word it left stands in the line as it was written, and a word
// it wrote stands as the reading it put in, with whatever particle it fitted onto the end of it.
fn touched(conversion: &Converted, word: &str) -> bool {
  conversion.left.iter().any(|left| left.written == word)
    || conversion.changed.iter().any(|change| stands_as(&change.said, word))
}

// Whether `word` is the reading the conversion wrote, with a standing particle written onto its end or nothing on it.
fn stands_as(said: &str, word: &str) -> bool {
  let Some(stood_on) = word.strip_prefix(said) else {
    return false;
  };

  stood_on.is_empty() || crate::script::spoken::standing_particle(stood_on) == Some(stood_on)
}

// What a corrected word was written as in the script: for a word the conversion wrote, the spelling or figure it put
// its reading in place of, and for a word it left, the word as it stands. A reading is held to the rule of what it
// replaces, so a figure mended for the line's context still has to say the figures the script wrote.
fn answered_as<'a>(conversion: &'a Converted, word: &'a str) -> &'a str {
  conversion
    .changed
    .iter()
    .find(|change| stands_as(&change.said, word))
    .map_or(word, |change| change.written.as_str())
}

// Whether the line a review's answer gives is spoken whole: within the bound every line's spoken words are held to,
// and holding nothing the check finds. Code set every word of it in its place, so no word of it can be left out or
// moved; what stands to be found is a word no voice says.
fn speakable(line: &str, language: Language) -> Result<(), Refusal> {
  if line.trim().chars().count() > MOST_SPOKEN {
    return Err(Refusal::Unread(format!("the spoken words run past {MOST_SPOKEN} characters")));
  }

  match found(line, line, language)? {
    Some(found) => Err(Refusal::Unconverted(found)),
    None => Ok(()),
  }
}

// The answer as the model wrote it: the one JSON object it holds, whatever text stands around it.
fn read_answer(written: &str) -> Result<Answer, Refusal> {
  let object = match (written.find('{'), written.rfind('}')) {
    (Some(start), Some(end)) if start < end => &written[start..=end],
    _ => return Err(Refusal::Unread("the answer held no JSON object".to_owned())),
  };

  serde_json::from_str(object).map_err(|why| Refusal::Unread(format!("the answer did not read: {why}")))
}

// The send the review is asked: the line's language, the script, the converted line, the two lists of what the
// conversion changed and left with the reason each word was left, and the word the last answer failed on where it
// failed. The voice name table is never handed over: every reading it agrees for the line already stands in the words.
fn send_prompt(
  language: Language,
  script: &str,
  conversion: &Converted,
  failed: Option<&Finding>,
) -> String {
  let mut prompt = format!("The line's language: {}.\n\n", language.named());

  prompt.push_str(
    "The words of the line have already been converted by the engine's own rules. Answer only your corrections: each \
     `written` one word of the converted line exactly as it stands there, and `said` the whole word to say in its \
     place, its particle written onto it. Every word you do not name is said as the converted line holds it, so a word \
     still written in another language's letters, in figures, or with a mark is a word no voice can say.\n",
  );

  prompt.push_str("\nThe script, the words as they were written:\n===\n");
  prompt.push_str(script.trim());
  prompt.push_str("\n===\n");

  prompt.push_str("\nThe converted line, what the voice is handed unless you change it:\n===\n");
  prompt.push_str(conversion.line.trim());
  prompt.push_str("\n===\n");

  prompt.push_str("\nWhat the rules changed, each word of the script and the reading put in its place:\n");

  if conversion.changed.is_empty() {
    prompt.push_str("(nothing)\n");
  }

  for change in &conversion.changed {
    prompt.push_str(&format!("- {}: {}\n", change.written, change.said));
  }

  prompt.push_str("\nWhat the rules left, each word and why it was left:\n");

  if conversion.left.is_empty() {
    prompt.push_str("(nothing)\n");
  }

  for left in &conversion.left {
    prompt.push_str(&format!("- {}: {}\n", left.written, left.reason.named()));
  }

  if language == Language::Ko {
    prompt.push_str("\nRuns said in one breath, each as its parts are spelled and then as it is written, the way it sounds:\n");

    for [parts, sounded] in &crate::script::words::VOICE_SCRIPT.spoken.sounded {
      prompt.push_str(&format!("- {parts}: {sounded}\n"));
    }
  }

  if let Some(found) = failed {
    prompt.push_str(&format!(
      "\nThe line your last answer gave failed the check: {found}. Name that word again, mended, and keep every other \
       correction you made.\n"
    ));
  }

  prompt.push_str("\nAnswer with the JSON object alone: `corrections`.\n");

  prompt
}

// The reading a row of the table gives in `language`, where it gives one.
fn reading_of(name: VoiceName, language: Language) -> Option<(String, String)> {
  let said = match language {
    Language::Ko => name.ko,
    Language::En => name.en,
  };

  (!said.trim().is_empty()).then_some((name.written, said))
}

// Why the conversion left this word, where it left it at all: a word it changed, or one it neither left nor wrote, is
// none of the table's business (`docs/boundary-api.md`, 「How the engine derives the spoken words」).
fn left_as(conversion: &Converted, word: &str) -> Option<Reason> {
  conversion.left.iter().find(|left| left.written == word).map(|left| left.reason)
}

// Where a review's correction belongs in the voice name table: the spelling and the reading to keep for it. None
// where the word is read for this line alone, which is every word the conversion wrote, every word it left as an
// address, a path or code, as one of several readings or as one its row says nothing of on the owner's word, and every
// word that is no spelling: an identifier, a run of seven or more hexadecimal characters holding a figure, among them,
// and a reading the check refuses against its own spelling.
fn kept_name<'a>(
  conversion: &'a Converted,
  language: Language,
  correction: &'a Correction,
) -> Result<Option<(&'a str, &'a str)>, Unfilled> {
  let written = correction.written.trim();
  let said = correction.said.trim();

  let Some(reason) = left_as(conversion, written) else {
    return Ok(None);
  };

  // A reading of a word nothing could say is taken for the spelling only where the word is a name. A figure the
  // review reads is read for this line alone: the rules are a number's, and one they left unread has more than one
  // reading right, which is the line's to say and not the spelling's.
  let new_name = reason == Reason::NoRule && !written.chars().any(|character| character.is_numeric());

  if said.is_empty() || !(new_name || reason == Reason::Refused) {
    return Ok(None);
  }

  let Some((spelling, read)) = name_of(written, said) else {
    return Ok(None);
  };

  if is_identifier(spelling) || found_in_reading(spelling, read, language)?.is_some() {
    return Ok(None);
  }

  Ok(Some((spelling, read)))
}

// Each name the review read kept in the voice name table, so the next line says it by the conversion with no model
// asked: as a new row where the spelling stands in none, and over a row whose own reading the check refuses. The
// spelling is the word with the Korean written onto its end taken off, and the reading is what was answered for it
// with the same taken off, so a row is never keyed to a word wearing its particle nor read as one. A template the check
// names a reading with that does not fill is an error.
async fn keep_names(
  context: &Context,
  language: Language,
  conversion: &Converted,
  corrections: &[Correction],
) -> Result<(), Unfilled> {
  for correction in corrections {
    let Some((spelling, read)) = kept_name(conversion, language, correction)? else {
      continue;
    };

    let kept = match voices::keep_reading(&context.db, spelling, language, read, crate::now_ms()).await {
      Ok(true) => Ok(()),
      Ok(false) => mend_refused(context, language, spelling, read).await,
      Err(why) => Err(NotKept::Store(why.to_string())),
    };

    match kept {
      Ok(()) => {}
      Err(NotKept::Store(why)) => eprintln!("voice: the reading of {spelling} was not kept: {why}"),
      Err(NotKept::Unfilled(why)) => return Err(why),
    }
  }

  Ok(())
}

// Why a reading was not kept in the table.
enum NotKept {
  Store(String),
  Unfilled(Unfilled),
}

// The spelling a corrected word is written with, and the reading answered for it: each with whatever Korean stands on
// its end taken off, which is where a particle or a copula is written onto a spelling. The reading gives up as much of
// its end as the word it answers wore, so a word answered as a word of the language keeps its own ending.
fn name_of<'a>(written: &'a str, said: &'a str) -> Option<(&'a str, &'a str)> {
  let written = own_word(written);
  let said = own_word(said);
  let (spelling, worn) = match crate::script::spoken::spelling_of(written) {
    Some(held) => held,
    None => (written, ""),
  };

  let read = reading_off(said, worn.chars().count());

  (!spelling.is_empty() && !read.is_empty()).then_some((spelling, read))
}

// A word with the sentence's own ending taken off its end: a row is keyed to what it is written with, and a full stop
// or a comma at the end of a word is the sentence's, not the word's.
fn own_word(word: &str) -> &str {
  word.trim_end_matches(|character: char| !character.is_alphanumeric())
}

// The words a review answered, with the last `worn` of them taken off where those are Korean syllables and something
// is left standing: the ending the word it answers wore is the ending this one stands on, and a reading is kept for
// the spelling alone.
fn reading_off(said: &str, worn: usize) -> &str {
  let characters: Vec<char> = said.chars().collect();
  let rests = characters.len().saturating_sub(worn);

  if worn == 0
    || rests == 0
    || !characters[rests..]
      .iter()
      .all(|character| crate::script::spoken::is_syllable(*character))
  {
    return said;
  }

  let stood_on: String = characters[rests..].iter().collect();

  &said[..said.len() - stood_on.len()]
}

// The row the table holds for a spelling written over with a chosen reading, where the check refuses the reading the
// row holds.
async fn mend_refused(
  context: &Context,
  language: Language,
  written: &str,
  said: &str,
) -> Result<(), NotKept> {
  let held = voices::said_name(&context.db, written)
    .await
    .map_err(|why| NotKept::Store(why.to_string()))?;
  let Some((spelling, refused)) = held.and_then(|row| reading_of(row, language)) else {
    return Ok(());
  };

  if found_in_reading(&spelling, &refused, language).map_err(NotKept::Unfilled)?.is_none() {
    return Ok(());
  }

  voices::mend_reading(&context.db, &spelling, language, &refused, said, crate::now_ms())
    .await
    .map(|_| ())
    .map_err(|why| NotKept::Store(why.to_string()))
}

// A slot asked under the synthesis's owner and a key drawn for it, for the line's asker, let in within the `pacing`'s
// span for its `tried` try — what the line holds it for told as it stands — and a role's session started on it, which
// agency binds the slot to; a slot whose session would not start is given back.
async fn stand(
  context: &Context,
  agency: &Agency,
  id: i64,
  asker: Option<&str>,
  pacing: Pacing,
  tried: u32,
  told: &mut (dyn FnMut(&str) + Send),
) -> Result<Held, Missed> {
  let spoken = &context.settings.spoken;
  let owner = owner(id);
  let ask = SlotAsk {
    request_key: format!("{owner}:{:016x}", rand::random::<u64>()),
    owner,
    role: spoken.role.clone(),
    source: SOURCE.to_owned(),
    asked_by: asker.map(str::to_owned),
    provider: spoken.provider.clone(),
    model: spoken.model.clone(),
  };
  let slot = agency
    .ask_slot(&ask)
    .await
    .map_err(|why| Missed::on_the_way(&why, format!("no slot was given: {why}")))?;
  let token = slot.token.clone();
  let slot = match admitted(agency, &context.clocks, slot, pacing, tried, told).await {
    Ok(slot) => slot,
    Err(missed) => {
      give_back(agency, &token, "cancelled: not let in", true).await;

      return Err(missed);
    }
  };
  let start = json!({
    "scope": "role",
    "slot": slot.token,
    "line": spoken.line,
    "systemPrompt": INSTRUCTIONS,
    "labels": { "voice": { "synthesis": id } },
    "toolsAllowed": [],
  });
  let session = match agency.start_session(&start).await {
    Ok(session) => session,
    Err(why) => {
      give_back(agency, &slot.token, "cancelled: no session", true).await;

      return Err(Missed::on_the_way(&why, format!("no session was started: {why}")));
    }
  };

  Ok(Held { slot, session })
}

// A derivation's session ended, which gives back the slot agency bound to it, and the slot then finished with what
// it came to.
async fn release(agency: &Agency, held: Held, outcome: &str) {
  end(agency, &held.session).await;
  give_back(agency, &held.slot.token, outcome, false).await;
}

// A slot given back; one agency did not take back is left to the owner's release as the next process starts.
async fn give_back(agency: &Agency, token: &str, outcome: &str, cancel: bool) {
  match agency.give_back(token, outcome, cancel).await {
    Ok(()) | Err(UnitError::Refused { status: 404, .. }) => {}
    Err(why) => eprintln!("voice: the slot {token} was not given back: {why}"),
  }
}

/// The owner a synthesis's slots are asked under.
fn owner(id: i64) -> String {
  format!("voice:synthesis:{id}")
}

/// Everything one synthesis holds of agency given back by its owner, as a derivation ended under its try leaves it.
pub async fn give_back_owned(agency: &Agency, id: i64) {
  let owner = owner(id);

  if let Err(why) = agency.release_owner(&owner).await {
    eprintln!("voice: what {owner} held of agency was not given back: {why}");
  }
}

/// Everything the syntheses an earlier process left unspoken hold of agency given back by their owners, before
/// any of them is taken up (docs/boundary-api.md, 「How the engine derives the spoken words」); how many slots
/// were.
pub async fn give_back_left(agency: &Agency, db: &sea_orm::DatabaseConnection) -> usize {
  let left = match crate::store::syntheses::unfinished(db).await {
    Ok(left) => left,
    Err(why) => {
      eprintln!("voice: the syntheses an earlier process left were not read: {why}");

      return 0;
    }
  };
  let mut given = 0;

  for row in left {
    let owner = owner(row.id);

    match agency.release_owner(&owner).await {
      Ok(released) => given += (released.cancelled + released.released) as usize,
      Err(why) => eprintln!("voice: what {owner} held of agency was not given back: {why}"),
    }
  }

  given
}

// One try: one send in the derivation's session. The answer where the model gave one, else agency's refusal or
// silence.
async fn one_try(agency: &Agency, held: &Held, send: &Try<'_>) -> Result<Tried, UnitError> {
  let ask = send_ask(&send.name, &send_prompt(send.language, send.script, send.conversion, send.failed));

  Ok(match agency.send(&held.session, &ask).await? {
    Sent::Wrote(written) => Tried::Answered(read_answer(&written).and_then(|answer| {
      let words = mended(send.conversion, &answer.corrections, send.language)?;

      speakable(&words, send.language).map(|()| Mended {
        words,
        corrections: answer.corrections,
      })
    })),
    ended @ Sent::Ended { .. } => Tried::Ended(ended.to_string()),
  })
}

// A slot waited on in its role's line: its admission asked again on the pacing's own while the pool holds it back,
// since the line lets in only a request whose owner is asking now, and what the pool holds it for told each time it
// changes. A slot the pool gives back before it is let in is asked about no more; one not let in within the span its
// try is waited for gives that try up, naming what held it.
async fn admitted(
  agency: &Agency,
  clocks: &Clocks,
  mut slot: Slot,
  pacing: Pacing,
  tried: u32,
  told: &mut (dyn FnMut(&str) + Send),
) -> Result<Slot, Missed> {
  // A try may stand in the role's line for as long as the line waits after it, so the pacing's tries bound a wait
  // for a slot as surely as they bound an answer that will not stand.
  let span = pacing.wait_after(tried);
  let due = clocks.now() + span;
  let mut said = String::new();

  while !slot.admitted() {
    if slot.ended() {
      let by = slot.ended_by.as_deref().unwrap_or("agency");
      let why = slot.outcome.as_deref().map(|outcome| format!(": {outcome}")).unwrap_or_default();

      return Err(Missed::Stopped(format!(
        "slot {} was {} by {by} before it was let in{why}",
        slot.token, slot.state
      )));
    }

    let held = held_for(agency, &slot.token).await;

    if held != said {
      told(&held);

      said = held;
    }

    clocks.until(clocks.now() + pacing.ask_again).await;

    // Agency answering nothing leaves the slot in its line and the try standing there; a refusal of the ask itself
    // is the line's own answer, and the try is not waited on further.
    match agency.admit(&slot.token).await {
      Ok(now) => slot = now,
      Err(why) if answered_nothing(&why) => {}
      Err(why) => return Err(Missed::Stopped(why.to_string())),
    }

    // A try's span is spent only once its line has been asked again and stands there still.
    if !slot.admitted() && clocks.now() >= due {
      return Err(Missed::Waiting(format!(
        "the pool did not let it in within {} s: {said}",
        span.as_secs()
      )));
    }
  }

  Ok(slot)
}

// What the pool holds a waiting slot for, in its own words kept on one line, or that it has said no reason.
async fn held_for(agency: &Agency, token: &str) -> String {
  match agency.held(token).await {
    Ok(request) => match request.held_for.as_deref().map(str::trim) {
      Some(held) if !held.is_empty() => held.lines().collect::<Vec<_>>().join("; "),
      _ => "the pool has given no reason for holding the slot".to_owned(),
    },
    Err(why) => format!("the held slot could not be read: {why}"),
  }
}

// The one send's body: the send's own parts alone, its road the session's.
fn send_ask(name: &str, prompt: &str) -> SendAsk {
  SendAsk {
    prompt: prompt.to_owned(),
    resume: ResumeAsk {
      kind: "fresh".to_owned(),
    },
    name: name.to_owned(),
    title: "The spoken words of a line".to_owned(),
    // The derivation stands under no room.
    chat: 0,
    hears_words: false,
    variables: json!({}),
  }
}

// A session ended once the spoken words stand, a busy one asked again until it is gone; one agency would not end is left
// to agency, which ends every thrown-away session its process leaves.
async fn end(agency: &Agency, session: &str) {
  loop {
    match agency.end_session(session).await {
      Ok(true) => return,
      Ok(false) => tokio::time::sleep(LOOK_AGAIN).await,
      Err(why) => {
        eprintln!("voice: session {session} was not ended: {why}");

        return;
      }
    }
  }
}

#[doc(hidden)]
pub mod testing {
  //! The pure parts of the derivation, for the tests.

  use super::*;

  /// The send the review is asked for the given language, script and conversion, the last failure named where there
  /// was one.
  pub fn prompt(
    language: Language,
    script: &str,
    conversion: &Converted,
    failed: Option<&Finding>,
  ) -> String {
    send_prompt(language, script, conversion, failed)
  }

  /// The line an answer the review wrote for `conversion` gives: its corrections read, put in place, and held to the
  /// rule a reading stands to and to the check, or why the answer does not stand.
  pub fn mends(answer: &str, conversion: &Converted, language: Language) -> Result<String, String> {
    let answer = read_answer(answer).map_err(Refusal::told)?;
    let words = mended(conversion, &answer.corrections, language).map_err(Refusal::told)?;

    speakable(&words, language).map(|()| words).map_err(Refusal::told)
  }

  /// The names a correction set is written into the table for: each spelling and the reading kept for it.
  pub fn names(
    conversion: &Converted,
    language: Language,
    corrections: &[Correction],
  ) -> Result<Vec<(String, String)>, Unfilled> {
    let mut names = vec![];

    for correction in corrections {
      if let Some((spelling, read)) = kept_name(conversion, language, correction)? {
        names.push((spelling.to_owned(), read.to_owned()));
      }
    }

    Ok(names)
  }
}
