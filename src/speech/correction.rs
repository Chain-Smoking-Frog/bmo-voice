//! What was heard, put right by the hearing corrections (`docs/voice-plan.md`, 「A hearing is put right by what was
//! learned」).

use std::collections::BTreeSet;

use regex::{Captures, Regex};

use crate::script::spoken::{fitted_particle, standing_particle};
use crate::wire::HearingCorrection;

/// A heard text with its misheard words replaced, and the `heard` of every row that changed it.
///
/// A row matches whatever the case, only where a word begins, over any spacing between its words. What is left of the
/// word stays, a particle it opens with fitted to the words now before it. The longer row wins, and nothing written
/// in is matched again.
pub fn corrected<'a>(
  text: &str,
  rows: &'a [HearingCorrection],
) -> Result<(String, BTreeSet<&'a str>), regex::Error> {
  let mut hit = BTreeSet::new();

  if rows.is_empty() {
    return Ok((text.to_owned(), hit));
  }

  let mut longest_first = rows.iter().collect::<Vec<_>>();

  longest_first.sort_by_key(|row| std::cmp::Reverse(row.heard.chars().count()));

  let keys = longest_first
    .iter()
    .map(|row| {
      let words = row.heard.split_whitespace().map(regex::escape).collect::<Vec<_>>();

      format!("({})", words.join(r"\s+"))
    })
    .collect::<Vec<_>>();
  let pattern =
    Regex::new(&format!(r"(?i)(^|[^\p{{L}}\p{{N}}_])(?:{})([\p{{L}}\p{{N}}_]*)", keys.join("|")))?;
  let written = pattern.replace_all(text, |found: &Captures| {
    // The groups: what stands before the word, one for each row, then the rest of the word.
    let Some((at, row)) = longest_first.iter().enumerate().find(|(at, _)| found.get(at + 2).is_some())
    else {
      return found[0].to_owned();
    };
    let said = &found[at + 2];
    let rest = &found[longest_first.len() + 2];
    let rest = match standing_particle(rest) {
      Some(particle) => format!("{}{}", fitted_particle(&row.meant, particle), &rest[particle.len()..]),
      None => rest.to_owned(),
    };

    if said != row.meant {
      hit.insert(row.heard.as_str());
    }

    format!("{}{}{rest}", &found[1], row.meant)
  });
  let written = written.into_owned();

  Ok((written, hit))
}
