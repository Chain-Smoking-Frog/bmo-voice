//! The engine's own reading rules (docs/voice-plan.md, 「Which language a line is said in」, 「How names are said」,
//! 「How figures are said」): the language a line's words are in, the voice name table's rows and the places its
//! spellings stand in a text, and which runs are identifiers. Everything here is mechanical; no model is asked.

use std::sync::LazyLock;

use bmo_text::js;
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::spoken::holds_korean;

/// The language a line is spoken in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
  Ko,
  En,
}

impl Language {
  /// The word that names the language.
  pub fn code(self) -> &'static str {
    match self {
      Self::Ko => "ko",
      Self::En => "en",
    }
  }

  /// The language a word names, or none.
  pub fn parse(word: &str) -> Option<Self> {
    match word {
      "ko" => Some(Self::Ko),
      "en" => Some(Self::En),
      _ => None,
    }
  }

  /// The language the written words of a line say they are in (docs/voice-plan.md, 「Which language a line is
  /// said in」): English where more of its words hold a Latin letter and no Hangul than hold a Hangul letter,
  /// Korean where as many or more hold Hangul, and none where no word holds either.
  pub fn of_line(text: &str) -> Option<Self> {
    let (korean, english) = text.split_whitespace().fold((0usize, 0usize), |(korean, english), word| {
      if holds_korean(word) {
        (korean + 1, english)
      } else if word.chars().any(is_latin_letter) {
        (korean, english + 1)
      } else {
        (korean, english)
      }
    });

    match (korean, english) {
      (0, 0) => None,
      (korean, english) if english > korean => Some(Self::En),
      _ => Some(Self::Ko),
    }
  }
}

// A letter of the Latin alphabet, in its plain or its full-width form.
fn is_latin_letter(character: char) -> bool {
  character.is_ascii_alphabetic()
    || ('\u{FF21}'..='\u{FF3A}').contains(&character)
    || ('\u{FF41}'..='\u{FF5A}').contains(&character)
}

/// One row of the voice name table: a spelling, and what a Korean and an English line say in its place,
/// empty where that language leaves it as written (docs/voice-plan.md, 「How names are said」).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct VoiceName {
  pub written: String,
  pub ko: String,
  pub en: String,
}

impl VoiceName {
  /// What a line said in this language says in this row's place.
  pub(super) fn reading(&self, language: Language) -> &str {
    match language {
      Language::Ko => &self.ko,
      Language::En => &self.en,
    }
  }
}

/// The shortest run of hexadecimal characters taken for an identifier: a commit hash as git abbreviates it.
const IDENTIFIER_LEAST: usize = 7;

/// Whether a spelling is an identifier rather than a name: a run of hexadecimal characters as long as an abbreviated
/// commit hash, holding a figure. It names one commit or one digest, so it is said by its first four characters
/// alone and a reading of it would never be read again (`docs/voice-plan.md`, 「How figures are said」).
pub fn is_identifier(written: &str) -> bool {
  written.chars().count() >= IDENTIFIER_LEAST
    && written.chars().all(|letter| letter.is_ascii_hexdigit())
    && written.chars().any(|letter| letter.is_ascii_digit())
}

// Whether a spelling stands at `at` as a word of its own, whatever its case: nothing that is a letter or a
// figure before it, and no roman letter or figure after it, so a Korean particle may follow.
fn name_at(text: &[char], at: usize, spelling: &[char]) -> bool {
  let end = at + spelling.len();

  end <= text.len()
    && text[at..end]
      .iter()
      .zip(spelling)
      .all(|(written, spelled)| written.to_lowercase().eq(spelled.to_lowercase()))
    && text.get(end).is_none_or(|next| !next.is_ascii_alphanumeric())
}

fn letter_or_figure(character: char) -> bool {
  static LETTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}]$").expect("a letter or a figure"));

  LETTER.is_match(character.encode_utf8(&mut [0; 4]))
}

/// A spelling standing in a text as a spelling of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found<'a> {
  /// The spelling as it was looked for, not as the text happens to be written.
  pub spelling: &'a str,
  /// Where its characters stand in the text.
  pub at: usize,
  /// How many characters of the text it holds.
  pub len: usize,
}

/// One walk of `text` answering every place any of `spellings` stands as a spelling of its own, in the order they
/// stand in it (docs/voice-plan.md, 「How names are said」). A spelling is whole where nothing that is a letter or
/// a figure stands before it and no roman letter or figure follows it, so a Korean particle may be written onto
/// one, and a spelling holding a hyphen, a dot, a space or a figure is matched as it is keyed. Matches are made
/// without regard to case, as the table is keyed, and where two spellings stand at one place the longer is taken,
/// so a name that holds a shorter one inside it is taken whole.
pub fn places<'a>(text: &str, spellings: impl IntoIterator<Item = &'a str>) -> Vec<Found<'a>> {
  let mut spellings = spellings
    .into_iter()
    .filter(|spelling| !spelling.is_empty())
    .map(|spelling| (spelling, js::chars(spelling)))
    .collect::<Vec<_>>();

  spellings.sort_by_key(|(_, characters)| std::cmp::Reverse(js::units_of(characters)));

  let characters = js::chars(text);
  let mut found = vec![];
  let mut at = 0;

  while at < characters.len() {
    let free = at == 0 || !letter_or_figure(characters[at - 1]);
    let matched = free
      .then(|| spellings.iter().find(|(_, spelling)| name_at(&characters, at, spelling)))
      .flatten();

    let Some((spelling, spelling_characters)) = matched else {
      at += 1;
      continue;
    };

    found.push(Found {
      spelling,
      at,
      len: spelling_characters.len(),
    });
    at += spelling_characters.len();
  }

  found
}
