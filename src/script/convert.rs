//! The mechanical conversion of a line's written words into words a voice can say
//! (`docs/voice-plan.md`, 「The mechanical conversion」): every reading the voice name table agrees for the line goes
//! in where it says a whole word, the particle after a name follows the reading put in, and every word the code
//! cannot say whole is left as it was written, with the reason it was left. Nothing here asks a model, and nothing
//! here speaks a line.

use std::collections::BTreeMap;

use bmo_text::js;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::figures::{Settled, is_figure_mark, said_word, spelled_out};
use super::reading::{Found, Language, VoiceName, places};
use super::spoken::{fitted_particle, standing_particle};
use super::unconverted::{found_in_reading, is_mark, unconverted};
use super::words::Unfilled;

/// Which of the conversion's rules said a word of the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
  /// A reading the voice name table agrees for the spelling the line writes.
  Name,
  /// The form of a particle written onto a name, fitted to the reading put in.
  Particle,
  /// A word of figures said by the engine's figure rules, an identifier among them
  /// (`docs/voice-plan.md`, 「How figures are said」).
  Figure,
  /// A capital-letter abbreviation the table has no row for, said by the names of its letters
  /// (`docs/voice-plan.md`, 「The mechanical conversion」).
  Letters,
}

/// Why the conversion left a word as the line wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
  /// No row of the table and no rule of the engine's says how the word is read.
  NoRule,
  /// A row says part of the word and not the whole of it, so none of it is put in.
  Partial,
  /// The row that holds the word says nothing in the language the line is said in.
  NoReading,
  /// The row's own reading is one the check of a line's spoken words refuses for its spelling.
  Refused,
  /// More than one reading is right for the word, so none is guessed.
  Several,
  /// The word holds a mark nothing here says how to read: one an address, a path, code or markup is written with, or
  /// one written between the parts of a word, which a voice would pause at.
  Mark,
}

/// One word of the line the conversion changed: the words as the line wrote them, the words put in their place, and
/// the rule that said them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Change {
  pub written: String,
  pub said: String,
  pub rule: Rule,
}

/// One word the conversion left: the word as the line wrote it, whole, and why it was left.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Left {
  pub written: String,
  pub reason: Reason,
}

impl Reason {
  /// What the reason is called in the review's request, in the words it is handed: a left word is asked about by the
  /// reason it was left, and the review reads nothing of the table itself
  /// (`docs/voice-plan.md`, 「The mechanical conversion」).
  pub fn named(self) -> &'static str {
    match self {
      Self::NoRule => "no row of the table and no rule of the engine's says how it is read",
      Self::Partial => "a row says part of the word and not the whole of it",
      Self::NoReading => "its row says nothing in this language, on the owner's word",
      Self::Refused => "its row's own reading is one the check of spoken words refuses",
      Self::Several => "more than one reading is right for it, so none was guessed",
      Self::Mark => "it holds a mark of an address, a path, code or markup, or one a voice would pause at",
    }
  }
}

/// A line as the conversion gave it back: the converted words, every word it changed and every word it left, each in
/// the order it stands in the line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Converted {
  pub line: String,
  pub changed: Vec<Change>,
  pub left: Vec<Left>,
}

// What the table agrees for one spelling: the one reading it says in this language, more than one, or none at all.
enum Reading {
  One(String),
  Several,
  None,
}

// Every spelling of the table, keyed as `places` matches it, without regard to case, with what it agrees in this
// language. Two rows keyed to one spelling that agree different readings give more than one reading, which is never
// guessed; a spelling the table holds with no reading in this language is still a spelling the line holds.
fn readings(names: &[VoiceName], language: Language) -> BTreeMap<String, Reading> {
  let mut agreed: BTreeMap<String, Reading> = BTreeMap::new();

  for name in names {
    if name.written.trim().is_empty() {
      continue;
    }

    let key = name.written.to_lowercase();
    let said = name.reading(language);

    if said.trim().is_empty() {
      agreed.entry(key).or_insert(Reading::None);
      continue;
    }

    match agreed.get(&key) {
      Some(Reading::One(already)) if already == said => {}
      Some(Reading::None) | None => {
        agreed.insert(key, Reading::One(said.to_owned()));
      }
      Some(Reading::Several) => {}
      Some(Reading::One(_)) => {
        agreed.insert(key, Reading::Several);
      }
    }
  }

  agreed
}

// Where a word of the line stands, in characters: what lies between two spaces, and every pair of them a spelling of
// the table runs across, since a row is keyed to a spelling that may itself hold a space.
struct Word {
  start: usize,
  end: usize,
}

fn words(characters: &[char], found: &[Found]) -> Vec<Word> {
  let mut words: Vec<Word> = vec![];
  let mut at = 0;

  while at < characters.len() {
    if characters[at].is_whitespace() {
      at += 1;
      continue;
    }

    let start = at;

    while at < characters.len() && !characters[at].is_whitespace() {
      at += 1;
    }

    // A spelling that begins in the word before this one and reaches into it is one spelling written across the
    // space between them, and the two make one word.
    let runs_across = found.iter().any(|found| found.at < start && start < found.at + found.len);

    match words.last_mut() {
      Some(last) if runs_across => last.end = at,
      _ => words.push(Word { start, end: at }),
    }
  }

  words
}

// The word's own letters: whatever stands at either end of it that is no letter and no figure is the sentence's, not
// the word's to say.
fn core(characters: &[char], word: &Word) -> (usize, usize) {
  let spoken = |character: &char| character.is_alphabetic() || character.is_numeric();
  let begins = word.start
    + characters[word.start..word.end]
      .iter()
      .take_while(|character| !spoken(character))
      .count();
  let ends = word.end
    - characters[begins..word.end]
      .iter()
      .rev()
      .take_while(|character| !spoken(character))
      .count();

  (begins, ends)
}

// What the readings leave of a word's own letters: every character of them no reading covers and that the line's
// language does not say as it stands.
fn unsaid(characters: &[char], word: &Word, held: &[&Found], language: Language) -> Vec<char> {
  let (begins, ends) = core(characters, word);
  let covered = |at: &usize| held.iter().any(|found| *at >= found.at && *at < found.at + found.len);

  (begins..ends)
    .filter(|at| !covered(at))
    .map(|at| characters[at])
    .filter(|character| !says_itself(*character, language))
    .collect()
}

// Whether the line's language says a character as it stands: a letter of the language the line is said in does, a
// letter of the other script, a figure and every mark do not.
fn says_itself(character: char, language: Language) -> bool {
  character.is_alphabetic() && !language.foreign_letter(character)
}

// Whether everything a language leaves unsaid of a word is a figure's own parts: figures, and the marks a figure is
// written with, with at least one figure among them. Such a word is one the figure rules did not settle, which is the
// review's to read, and not a word an address, a path or code is written with.
fn says_a_figure(unsaid: &[char]) -> bool {
  unsaid.iter().any(|character| character.is_numeric())
    && unsaid.iter().all(|character| character.is_numeric() || is_figure_mark(*character))
}

// Why the conversion stops at one word, in the order the reasons tell most: a row that agrees more than one reading,
// then a row that says nothing or says what the check refuses, then a word whose parts cannot all be said.
fn reason(
  characters: &[char],
  word: &Word,
  held: &[&Found],
  agreed: &BTreeMap<String, Reading>,
  language: Language,
) -> Result<Option<Reason>, Unfilled> {
  for found in held {
    match agreed.get(found.spelling) {
      Some(Reading::Several) => return Ok(Some(Reason::Several)),
      Some(Reading::None) => return Ok(Some(Reason::NoReading)),
      Some(Reading::One(said)) if found_in_reading(found.spelling, said, language)?.is_some() => {
        return Ok(Some(Reason::Refused));
      }
      _ => {}
    }
  }

  let written = js::text(&characters[word.start..word.end]);

  if held.is_empty() {
    return Ok(unconverted(&written, language).map(|_| {
      // A word of figures the line's language does not say for itself is the review's, and a mark a figure is written
      // with is no mark of an address, a path or code: an English line's figures reach here, where its rules do not
      // run, and so does a Korean word whose figure the rules would not settle
      // (`docs/voice-plan.md`, 「The mechanical conversion」).
      if says_a_figure(&unsaid(characters, word, &[], language)) || !written.chars().any(is_mark) {
        Reason::NoRule
      } else {
        Reason::Mark
      }
    }));
  }

  let stops = unsaid(characters, word, held, language);

  if stops.is_empty() {
    return Ok(None);
  }

  // A mark of an address, a path, code or markup first, since that is said for what it names and never letter by
  // letter; a letter the line's language does not say next, since a row said only part of the word; and a mark
  // written between the parts of the word last, since a voice would pause where it stands.
  let address = stops.iter().any(|character| is_mark(*character));
  let letters = stops.iter().any(|character| character.is_alphabetic());

  Ok(Some(if address || !letters { Reason::Mark } else { Reason::Partial }))
}

/// A line's written words with every reading the table agrees put in where it says a whole word, the particle after
/// each name fitted to the reading it now stands on, and every word the code cannot say whole left as the line wrote
/// it (`docs/voice-plan.md`, 「The mechanical conversion」). A word that is left is left whole and named once: no
/// reading is ever written into part of a word, and nothing left is echoed with a part of itself. A template a
/// figure's reading is filled into that does not fill is an error, and no line is converted.
pub fn convert(line: &str, language: Language, names: &[VoiceName]) -> Result<Converted, Unfilled> {
  let agreed = readings(names, language);
  let characters = js::chars(line);
  let found = places(line, agreed.keys().map(String::as_str));

  let mut out = String::new();
  let mut changed = vec![];
  let mut left = vec![];
  let mut at = 0;
  let mut previous = String::new();

  for word in words(&characters, &found) {
    out.extend(characters[at..word.start].iter());
    at = word.end;

    let written = js::text(&characters[word.start..word.end]);
    let held: Vec<&Found> = found
      .iter()
      .filter(|found| found.at >= word.start && found.at + found.len <= word.end)
      .collect();

    // Where the table has no row for a word, the figure rules say it: a Korean line's, since an English line's
    // figures are read in English by the review.
    if held.is_empty() && language == Language::Ko {
      let said = said_word(&written, &previous, &js::text(&characters[word.end..]))?;

      match said {
        Settled::Said(said) => {
          if said != written {
            changed.push(Change {
              written: written.clone(),
              said: said.clone(),
              rule: Rule::Figure,
            });
          }

          previous = written;
          out.push_str(&said);
          continue;
        }
        Settled::Several => {
          previous = written.clone();
          out.push_str(&written);
          left.push(Left {
            written,
            reason: Reason::Several,
          });
          continue;
        }
        Settled::Unsayable => {
          if let Some(said) = abbreviation(&characters, &word) {
            previous = written;
            out.push_str(&said.line);
            changed.extend(said.changed);
            continue;
          }
        }
      }
    }

    previous = written;

    match reason(&characters, &word, &held, &agreed, language)? {
      None => said(&characters, &word, &held, &agreed, &mut changed, &mut out),
      Some(reason) => {
        let written = js::text(&characters[word.start..word.end]);

        out.push_str(&written);
        left.push(Left { written, reason });
      }
    }
  }

  out.extend(characters[at..].iter());

  Ok(Converted {
    line: out,
    changed,
    left,
  })
}

// A capital-letter abbreviation said by the names of its letters.
struct Spelled {
  line: String,
  changed: Vec<Change>,
}

// A word of a Korean line the table holds no row for that is two or more capital roman letters and nothing else but
// the marks at its ends and a particle after the letters, said by the names of its letters with the particle fitted
// to them. None for any other word: a word with a small letter, a figure or a mark inside it is not an abbreviation.
fn abbreviation(characters: &[char], word: &Word) -> Option<Spelled> {
  let (begins, ends) = core(characters, word);
  let letters = characters[begins..ends]
    .iter()
    .take_while(|character| character.is_ascii_uppercase())
    .count();

  if letters < 2 {
    return None;
  }

  let rest: String = characters[begins + letters..ends].iter().collect();
  let particle = match rest.as_str() {
    "" => None,
    _ => Some(standing_particle(&rest).filter(|particle| *particle == rest)?),
  };

  let written = js::text(&characters[begins..begins + letters]);
  let reading = spelled_out(characters[begins..begins + letters].iter().copied());
  let mut changed = vec![Change {
    written,
    said: reading.clone(),
    rule: Rule::Letters,
  }];
  let mut line: String = characters[word.start..begins].iter().collect();

  line.push_str(&reading);

  if let Some(particle) = particle {
    let fitted = fitted_particle(&reading, particle);

    if fitted != particle {
      changed.push(Change {
        written: particle.to_owned(),
        said: fitted.clone(),
        rule: Rule::Particle,
      });
    }

    line.push_str(&fitted);
  }

  line.extend(characters[ends..word.end].iter());

  Some(Spelled { line, changed })
}

// One word the conversion says whole: every reading put in its place, the particle written onto a name fitted to the
// reading it stands on, and every change recorded as it was made.
fn said(
  characters: &[char],
  word: &Word,
  held: &[&Found],
  agreed: &BTreeMap<String, Reading>,
  changed: &mut Vec<Change>,
  out: &mut String,
) {
  let mut at = word.start;

  for found in held {
    let Some(Reading::One(reading)) = agreed.get(found.spelling) else {
      continue;
    };

    out.extend(characters[at..found.at].iter());
    out.push_str(reading);

    changed.push(Change {
      written: js::text(&characters[found.at..found.at + found.len]),
      said: reading.clone(),
      rule: Rule::Name,
    });

    at = found.at + found.len;

    // The particle written onto a name follows how the name is now said.
    let rest: String = characters[at..word.end].iter().collect();

    let Some(particle) = standing_particle(&rest) else {
      continue;
    };

    let fitted = fitted_particle(reading, particle);

    if fitted != particle {
      changed.push(Change {
        written: particle.to_owned(),
        said: fitted.clone(),
        rule: Rule::Particle,
      });
    }

    out.push_str(&fitted);
    at += particle.chars().count();
  }

  out.extend(characters[at..word.end].iter());
}
