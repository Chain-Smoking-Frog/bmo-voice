//! A script cut into its sentences. `synth/reading.py` holds the same rule for the lines a speech server reads.

use std::sync::LazyLock;

use regex::Regex;

// The marks that may open a word, before its first letter.
const OPENING: &[char] = &['"', '\'', '“', '‘', '(', '[', '{'];

// The abbreviations whose full stop ends no sentence, whatever follows.
static GOES_ON: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new(r"^(?:Mr|Mrs|Ms|Dr|Prof|[Vv]s|[Ee]\.g|[Ii]\.e)\.$").expect("the pattern is a constant")
});

// The abbreviations and initials whose full stop ends a sentence unless what follows carries it on. `I` alone is the
// word.
static MAY_END: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new(r"^(?:Jr|Sr|St|[A-HJ-Z]|(?:[A-Z]\.)+[A-Z])\.$").expect("the pattern is a constant")
});

// A common first word of a sentence. One a full stop follows at once is an initial.
static OPENS: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new(
    r"(?x)^(?:
      A|After|And|Are|At|But|Can|Could|Did|Do|Does|He|Her|His|How|I|If|In|Is|It|
      Its|My|Now|On|Our|Please|Shall|She|Should|That|The|Their|Then|There|These|They|
      This|Those|Was|We|Were|What|When|Where|Which|Who|Why|Will|Would|Yes|You|Your
    )(?:[^\w.]|$)",
  )
  .expect("the pattern is a constant")
});

static LATIN: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"^\p{Latin}").expect("the pattern is a constant"));

/// A script's sentences: the text cut after each end mark that closes a sentence, its own marks kept. A mark
/// inside a figure or an address closes nothing, nor does the full stop of an abbreviation or an initial.
pub fn sentences_of(script: &str) -> Vec<String> {
  let mut sentences = Vec::new();
  let mut start = 0;

  for (at, mark) in script.char_indices() {
    if !matches!(mark, '.' | '!' | '?' | '。' | '！' | '？' | '…') {
      continue;
    }

    let end = at + mark.len_utf8();
    let (said, rest) = (&script[start..end], &script[end..]);

    if (rest.is_empty() || rest.starts_with(char::is_whitespace)) && !goes_on(said, rest) {
      sentences.push(said.trim().to_owned());
      start = end;
    }
  }

  let last = script[start..].trim();

  if !last.is_empty() {
    sentences.push(last.to_owned());
  }

  sentences
}

// Whether the words said so far end on an abbreviation or an initial that the rest carries on from. A line break
// always ends the sentence.
fn goes_on(said: &str, rest: &str) -> bool {
  let word = said.split_whitespace().next_back().unwrap_or_default().trim_start_matches(OPENING);
  let following = rest.trim_start();
  let gap = &rest[..rest.len() - following.len()];

  if gap.contains('\n') {
    return false;
  }

  let following = following.trim_start_matches(OPENING);

  GOES_ON.is_match(word)
    || MAY_END.is_match(word) && LATIN.is_match(following) && !OPENS.is_match(following)
}
