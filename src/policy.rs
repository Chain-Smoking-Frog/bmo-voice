//! The voice's own policy values (`policy/voice.toml`), read once.

use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

const SOURCE: &str = include_str!("../policy/voice.toml");

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VoicePolicy {
  /// The emotions a voice may be asked to speak with.
  pub emotions: Vec<String>,
  /// The engines a served voice may belong to.
  pub engines: Vec<String>,
  /// What every token the voice makes as a credential opens with.
  pub token_prefix: String,
  /// The spans of the clocks that end a synthesis.
  pub clocks: ClockSpans,
  /// What `bmo-voice speech-check` holds a voice's speech to.
  pub speech_check: SpeechTargets,
  /// How speakers are told apart.
  pub speakers: SpeakerPolicy,
  /// How a live talk is heard.
  pub talk: TalkPolicy,
  /// How a live talk's voices and sounds are listened for.
  pub live: LivePolicy,
}

/// The values a live talk is heard by (`docs/boundary-api.md`, 「The policy」).
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TalkPolicy {
  /// The new sound, in milliseconds, a part's words are heard again for while it is being said.
  pub partial_new_ms: u64,
  /// How many milliseconds after one judging of a pause the next is made.
  pub judge_again_ms: u64,
  /// How long the card stays held after a talk's last voice.
  pub card_hold_seconds: u64,
  /// The pause, in milliseconds, below which a part ends at `early_probability` alone.
  pub early_pause_ms: u64,
  /// The probability that ends a part in a pause shorter than `early_pause_ms`.
  pub early_probability: f32,
  /// The probability that ends a part in a longer pause.
  pub probability: f32,
  /// The silence, in milliseconds from its end, after which a part with more to come is told rested.
  pub rest_ms: u64,
}

/// The values the models listening to a live talk are fed by (`docs/boundary-api.md`, 「The policy」).
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LivePolicy {
  /// The new sound, in milliseconds, between two hearings of the diarizer.
  pub step_ms: u64,
  /// The most new sound, in milliseconds, one hearing takes where the diarizer has fallen behind.
  pub step_most_ms: u64,
  /// The most speech, in seconds, the diarizer hears again before the new sound.
  pub memory_seconds: u64,
  /// The latest speech, in seconds, of each voice the diarizer hears again whatever its age.
  pub voice_memory_seconds: u64,
  /// The sound just before the new one, in milliseconds, the diarizer hears again as it came.
  pub tail_ms: u64,
  /// The sound, in milliseconds, between two askings of the sound tagger.
  pub sound_every_ms: u64,
  /// The latest sound, in milliseconds, the tagger is asked about.
  pub sound_window_ms: u64,
  /// The least sound nobody speaks in, in milliseconds, the tagger is asked about.
  pub sound_least_ms: u64,
  /// The probability from which a class is heard.
  pub sound_starts: f32,
  /// The probability under which a heard class is no longer.
  pub sound_ends: f32,
  /// How long, in milliseconds, a class is gone before it has ended.
  pub sound_ends_after_ms: u64,
  /// How long, in milliseconds, a class is heard before it is told though it goes on.
  pub sound_told_after_ms: u64,
  /// How long, in seconds, a told class is gone before it is told again.
  pub sound_again_after_seconds: u64,
  /// The most classes one telling names.
  pub sounds_most: usize,
}

/// The values speakers are told apart by (`docs/boundary-api.md`, 「The policy」).
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpeakerPolicy {
  /// The model the embeddings come from.
  pub model: String,
  /// The score a sound's best registered person must reach.
  pub threshold: f32,
  /// The score a judged utterance must reach against a voice of its talk to join it.
  pub talk_threshold: f32,
  /// How far the best score must stand over the next person's.
  pub margin: f32,
  /// The shortest sound, in seconds, that is judged.
  pub min_seconds: f64,
  /// The least, in seconds, a voice itself says in a part of a live talk for the part to be embedded.
  pub part_min_seconds: f64,
  /// The score an expected person must reach against all a live voice has said.
  pub expected_threshold: f32,
  /// How far that score must stand over anyone else's.
  pub expected_margin: f32,
  /// The seconds a live voice has spoken from which it may be named as expected.
  pub settle_seconds: f64,
  /// The score one part must reach against its person to be added to their print.
  pub sure_threshold: f32,
  /// How many minutes a talk nobody spoke in is kept.
  pub talk_forget_minutes: u64,
  /// The most utterances a talk keeps to learn a print from.
  pub talk_utterances_most: usize,
}

/// The targets of the speech check (`docs/boundary-api.md`, 「The speech check」).
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpeechTargets {
  /// How long a whole line may take to make, as a share of the length of its sound.
  pub total_ratio: f64,
  /// The first sound's target, in milliseconds, of a line whose first piece was read or converted on the processor.
  pub processor_first_sound_ms: u64,
  /// The first sound's target, in milliseconds, of each size of line.
  pub first_sound_ms: std::collections::BTreeMap<String, u64>,
}

/// The spans of the clocks that end a synthesis or a transcription nothing else would end (`docs/boundary-api.md`, 「The clocks」),
/// in whole seconds, and the count of tries the spoken words' clock allows.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClockSpans {
  /// How long a synthesis or a transcription its caller has not read waits before it fails.
  pub caller_gone_seconds: u64,
  /// How long a transcription may take from its turn coming.
  pub transcription_seconds: u64,
  /// How long one call to reach a line's node may take.
  pub node_answer_seconds: u64,
  /// How long a speech API may take to answer a line's first sound, and each piece after it.
  pub speech_answer_seconds: u64,
  /// How long a registered speech service may take to answer a call, and each piece of its sound after it.
  pub service_answer_seconds: u64,
  /// How long a line whose name table did not answer waits after its first try that failed, doubled after each one
  /// after it.
  pub names_first_wait_seconds: u64,
  /// The longest wait between two tries of such a line.
  pub names_longest_wait_seconds: u64,
  /// How many tries of such a line fail before the line does.
  pub names_tries: u32,
}

/// The policy, read once.
pub static POLICY: LazyLock<VoicePolicy> = LazyLock::new(|| {
  toml::from_str(SOURCE).unwrap_or_else(|why| panic!("policy/voice.toml does not read: {why}"))
});
