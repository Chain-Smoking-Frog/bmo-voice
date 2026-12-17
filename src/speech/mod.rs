//! Where a line becomes sound (`docs/voice-plan.md`): this machine's card behind its one line, the card of a voice
//! node the arbiter's master grants a line, the voice servers on the voice nodes reached through each node's own
//! shell, and a speech API asked for a line over HTTP.

pub mod api;
pub mod card;
pub mod node;
pub mod spoken;
pub mod synth;

/// A path or a word as one word of a POSIX shell line: as it stands where it holds nothing a shell reads, quoted
/// otherwise.
pub fn shell_word(word: &str) -> String {
  shlex::try_quote(word).map_or_else(|_| "''".to_owned(), |quoted| quoted.into_owned())
}
