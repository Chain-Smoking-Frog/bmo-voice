//! Where a line becomes sound (`docs/voice-plan.md`): a speech API asked for a line over HTTP, the card of a voice
//! node the arbiter's master grants a forwarded line, the speech server on that node reached through the node's own
//! shell, the voice's tool entry on this machine, the turn model that judges whether a speaker is done, the speaker
//! model that tells who spoke, the models that listen to a live talk for who is speaking and what sounds, and what keeps each voice of a talk
//! one voice, and the alert sounds a voice's folder names.

pub mod alerts;
pub mod api;
pub mod card;
pub mod correction;
pub mod growing;
pub mod live_models;
pub mod node;
pub mod parts;
pub mod runtime;
pub mod services;
pub mod sounds;
pub mod speaker;
pub mod spoken;
pub mod synth;
pub mod tracker;
pub mod turn;

/// A path or a word as one word of a POSIX shell line: as it stands where it holds nothing a shell reads, quoted
/// otherwise.
pub fn shell_word(word: &str) -> String {
  shlex::try_quote(word).map_or_else(|_| "''".to_owned(), |quoted| quoted.into_owned())
}
