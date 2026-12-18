//! A line's spoken words where its caller gave none (`docs/boundary-api.md`, 「How the engine derives the spoken
//! words」): the mechanical conversion (`docs/voice-plan.md`, 「The mechanical conversion」), run with the whole voice
//! name table read for the line, gives the words the voice is handed as they stand. No model is asked: what the
//! conversion left in its own letters and what the check finds in the converted words are kept with the line's record,
//! and the line is spoken all the same. A line whose name table does not answer is converted again, asked again the way
//! the policy paces it.

use crate::context::Context;
use crate::script::convert::{self, Converted};
use crate::script::reading::Language;
use crate::script::unconverted::{Finding, found};
use crate::script::words::Unfilled;
use crate::store::voices;

/// How a line stands while its name table is asked again.
pub const CONVERTING: &str = "the line's words are being converted";

/// The most characters of spoken words a line holds, a caller's and a converted one's alike (docs/boundary-api.md,
/// 「Syntheses」): the line a voice server is handed whole.
pub const MOST_SPOKEN: usize = 30_000;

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

/// A line's conversion asked until it gives, the name table read again after each wait the policy sets, the first wait
/// doubled after each try that failed up to the longest, until the policy's count of tries is spent. `told` is handed
/// an English sentence each time the line waits.
pub async fn converted_again(
  context: &Context,
  language: Language,
  text: &str,
  told: &mut (dyn FnMut(&str) + Send),
) -> Result<Converted, String> {
  let pacing = context.clocks.names;
  let mut tried = 0;

  loop {
    tried += 1;

    let why = match converted(context, language, text).await {
      Ok(made) => return Ok(made),
      Err(NotConverted::Unfilled(why)) => {
        return Err(format!("the spoken words could not be converted: {why}"));
      }
      Err(NotConverted::Table(why)) => why,
    };

    if tried >= pacing.tries {
      return Err(format!("the spoken words could not be converted after {tried} tries: {why}"));
    }

    let wait = pacing.wait_after(tried);

    told(&format!("{why}; try {tried} of {}, asked again in {} s", pacing.tries, wait.as_secs()));
    context.clocks.until(context.clocks.now() + wait).await;
  }
}

/// The words the voice is handed for a line whose caller gave none, and what the check found in them.
#[derive(Debug)]
pub struct Mechanical {
  pub words: String,
  pub found: Option<Finding>,
}

/// Why a line's converted words are not spoken.
#[derive(Debug)]
pub enum Unspeakable {
  /// They run past [`MOST_SPOKEN`] characters.
  TooLong,
  /// A template the check names a reading with does not fill.
  Unfilled(Unfilled),
}

/// A line's converted words, white space around them trimmed, as the voice is handed them (`docs/boundary-api.md`,
/// 「The spoken words」), with the first thing the check finds in them: a word left in another language's letters is
/// found and still spoken.
pub fn mechanical(conversion: &Converted, language: Language) -> Result<Mechanical, Unspeakable> {
  let words = conversion.line.trim();

  if words.chars().count() > MOST_SPOKEN {
    return Err(Unspeakable::TooLong);
  }

  let found = found(&conversion.line, words, language).map_err(Unspeakable::Unfilled)?;

  Ok(Mechanical {
    words: words.to_owned(),
    found,
  })
}
