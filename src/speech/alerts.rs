//! The alert sounds joined into a spoken line: which files a voice's folder names for them, a file read as the sound
//! that stands beside speech, its loudness matched to the speech it is heard with, and where in a line's spoken words
//! it is heard.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::Deserialize;

use crate::script::convert;
use crate::script::reading::{Language, VoiceName};
use crate::script::spoken::{finished_script, spoken_script};
use crate::speech::spoken::mechanical;

/// The rate of an alert's samples, that of the bare samples a speech API answers.
pub const RATE: u32 = 24_000;

/// The longest an alert's file plays, in seconds.
pub const MOST_SECONDS: u32 = 2;

// The largest an alert's file is, which bounds what a sound of many channels takes to read.
const MOST_BYTES: u64 = 4 * 1024 * 1024;

// The sample rates a file is read at.
const RATES: std::ops::RangeInclusive<u32> = 8_000..=192_000;

// The stretch loudness is measured over, 50 ms.
const WINDOW: usize = RATE as usize / 20;

// How far under the loudest window a window still counts as sound and not a pause: 20 dB, as a factor.
const PAUSE: f64 = 0.1;

// How many windows of an opening line's speech must sound before its loudness is settled: 0.4 s of them.
const SETTLED: usize = 8;

// The loudness speech must have before it is settled, -35 dBFS: a quieter opening may yet grow louder.
const QUIET: f64 = 0.0178;

// The samples a joined sound rises or falls over at an edge another sound stands at, 5 ms.
const FADE: usize = RATE as usize / 200;

// The loudness under which a sound is silence, -60 dBFS.
const SILENCE: f64 = 0.001;

// The loudness an alert is given where the speech has none to match, -20 dBFS.
const ALONE: f64 = 0.1;

// The highest an alert's samples reach.
const PEAK: f64 = 0.9;

const FULL_SCALE: f64 = 32_768.0;

#[derive(Deserialize)]
struct Declared {
  #[serde(default)]
  alerts: BTreeMap<String, String>,
}

/// The `[alerts]` table of a voice folder's `voice.toml`: each sound's name with its WAV file, a path from the folder.
/// Empty where the file holds no such table.
pub fn declared(folder: &Path) -> Result<BTreeMap<String, String>, String> {
  let file = folder.join("voice.toml");
  let text =
    std::fs::read_to_string(&file).map_err(|why| format!("{} cannot be read: {why}", file.display()))?;

  toml::from_str::<Declared>(&text)
    .map(|declared| declared.alerts)
    .map_err(|why| format!("{} does not read: {why}", file.display()))
}

/// The sounds of these names a voice folder gives, read at the call. One the folder does not name, or whose file is no
/// alert, is left out and told in the journal; a folder that names no alerts at all gives none and tells nothing.
pub fn named<'a>(folder: &Path, names: impl IntoIterator<Item = &'a str>) -> BTreeMap<String, Alert> {
  let files = match declared(folder) {
    Ok(files) => files,
    Err(why) => {
      eprintln!("voice: no alert is heard: {why}");
      return BTreeMap::new();
    }
  };

  if files.is_empty() {
    return BTreeMap::new();
  }

  let mut alerts = BTreeMap::new();

  for name in names.into_iter().collect::<BTreeSet<_>>() {
    let read = match files.get(name) {
      Some(file) => inside(folder, file).and_then(|file| Alert::read(&file)),
      None => Err(format!("{} names no such alert", folder.join("voice.toml").display())),
    };

    match read {
      Ok(alert) => {
        alerts.insert(name.to_owned(), alert);
      }
      Err(why) => eprintln!("voice: the alert {name:?} is left out: {why}"),
    }
  }

  alerts
}

// The file a voice's folder names for an alert, looked at without opening it: a path of plain names that ends inside
// the folder once its links are followed, at a regular file of `MOST_BYTES` at most.
fn inside(folder: &Path, file: &str) -> Result<PathBuf, String> {
  let named = folder.join(file);

  if !Path::new(file)
    .components()
    .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
  {
    return Err(format!("{file:?} is no path inside {}", folder.display()));
  }

  let unfound = |why: std::io::Error| format!("{} cannot be read: {why}", named.display());
  let found = named.canonicalize().map_err(unfound)?;

  if !found.starts_with(folder.canonicalize().map_err(unfound)?) {
    return Err(format!("{} leads out of the voice's folder", named.display()));
  }

  let about = found.metadata().map_err(unfound)?;

  if !about.is_file() {
    return Err(format!("{} is no regular file", named.display()));
  }

  if about.len() > MOST_BYTES {
    return Err(format!("{} is larger than {MOST_BYTES} bytes", named.display()));
  }

  Ok(found)
}

/// An alert's sound: mono samples at [`RATE`], 1.0 the full scale.
#[derive(Clone, Debug)]
pub struct Alert {
  samples: Vec<f64>,
  loudness: f64,
}

impl Alert {
  /// A WAV file as an alert, its channels mixed into one and its rate made [`RATE`]; the reason where it cannot be
  /// read, plays longer than [`MOST_SECONDS`] or is silent. It rises and falls at its two ends, so that no join of it
  /// is heard as a click.
  pub fn read(file: &Path) -> Result<Self, String> {
    let unread = |why: hound::Error| format!("{} does not read as a WAV: {why}", file.display());
    let mut reader = hound::WavReader::open(file).map_err(unread)?;
    let spec = reader.spec();

    if !RATES.contains(&spec.sample_rate) {
      return Err(format!(
        "{} is sampled at {} Hz, and an alert at {} to {} Hz",
        file.display(),
        spec.sample_rate,
        RATES.start(),
        RATES.end()
      ));
    }

    // Asked of the header, so a long file is refused unread.
    if reader.duration() > MOST_SECONDS * spec.sample_rate {
      return Err(format!("{} plays longer than {MOST_SECONDS} seconds", file.display()));
    }

    let samples = match spec.sample_format {
      hound::SampleFormat::Int => {
        let full = 2.0_f64.powi(i32::from(spec.bits_per_sample) - 1);

        reader
          .samples::<i32>()
          .map(|sample| sample.map(|sample| f64::from(sample) / full))
          .collect::<Result<Vec<_>, _>>()
      }
      hound::SampleFormat::Float => reader
        .samples::<f32>()
        .map(|sample| sample.map(f64::from))
        .collect::<Result<Vec<_>, _>>(),
    }
    .map_err(unread)?;

    if !samples.iter().all(|sample| sample.is_finite()) {
      return Err(format!("{} holds samples that are no numbers", file.display()));
    }

    let mono = samples
      .chunks(usize::from(spec.channels))
      .map(|frame| frame.iter().sum::<f64>() / frame.len() as f64)
      .collect::<Vec<_>>();
    let mut samples = resampled(mono, spec.sample_rate);

    risen(&mut samples, 0);
    fallen(&mut samples);

    let loudness = loudness(&samples).ok_or_else(|| format!("{} is silent", file.display()))?;

    Ok(Self { samples, loudness })
  }

  /// The alert as 16-bit samples as loud as `speech`, the 16-bit samples at [`RATE`] it is heard with, or as loud as
  /// an alert stands alone where those are silent; quieter where its highest sample would pass the peak kept.
  pub fn beside(&self, speech: &[i16]) -> Vec<i16> {
    let speech = speech.iter().map(|&sample| f64::from(sample) / FULL_SCALE).collect::<Vec<_>>();
    let peak = self.samples.iter().fold(0.0_f64, |peak, sample| peak.max(sample.abs()));
    let gain = (loudness(&speech).unwrap_or(ALONE) / self.loudness).min(PEAK / peak);

    self.samples.iter().map(|sample| (sample * gain * FULL_SCALE).round() as i16).collect()
  }
}

/// Whether a line's opening speech, 16-bit samples at [`RATE`], tells how loud the line is, so that an alert before it
/// need wait for no more of it.
pub fn settled(speech: &[i16]) -> bool {
  let whole = speech.len() - speech.len() % WINDOW;
  let speech = speech[..whole].iter().map(|&sample| f64::from(sample) / FULL_SCALE).collect::<Vec<_>>();

  sounding(&speech).is_some_and(|(windows, loudness)| windows >= SETTLED && loudness >= QUIET)
}

// How loud a sound is where it sounds, none where it is silent throughout.
fn loudness(samples: &[f64]) -> Option<f64> {
  sounding(samples).map(|(_, loudness)| loudness)
}

// The windows of a sound within `PAUSE` of the loudest, how many they are and their root mean square; none where it is
// silent throughout.
fn sounding(samples: &[f64]) -> Option<(usize, f64)> {
  let power =
    |window: &[f64]| window.iter().map(|sample| sample * sample).sum::<f64>() / window.len() as f64;
  let loudest = samples.chunks(WINDOW).map(power).fold(0.0, f64::max);

  if loudest.sqrt() < SILENCE {
    return None;
  }

  let sounding = samples
    .chunks(WINDOW)
    .filter(|window| power(window) >= loudest * PAUSE * PAUSE)
    .collect::<Vec<_>>();

  Some((sounding.len(), power(&sounding.concat()).sqrt()))
}

// Samples whose first stands `from` samples into a sound, raised over that sound's first `FADE`.
fn risen(samples: &mut [f64], from: usize) {
  for (at, sample) in (from..FADE).zip(samples) {
    *sample *= at as f64 / FADE as f64;
  }
}

// The samples a sound ends on, lowered over its last `FADE`.
fn fallen(samples: &mut [f64]) {
  for (left, sample) in (0..FADE).zip(samples.iter_mut().rev()) {
    *sample *= left as f64 / FADE as f64;
  }
}

/// The speech of one part of a line as it comes, 16-bit samples at [`RATE`] in bytes cut anywhere, made to rise from
/// the sound before it and fall to the one after it, its length kept.
pub struct Joined {
  after_sound: bool,
  before_sound: bool,
  passed: usize,
  held: Vec<u8>,
}

impl Joined {
  /// A part another sound stands before, after, or both.
  pub fn new(after_sound: bool, before_sound: bool) -> Self {
    Self {
      after_sound,
      before_sound,
      passed: 0,
      held: vec![],
    }
  }

  /// The whole samples that can be heard once `bytes` have come: all but those the part may turn out to end on.
  pub fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
    self.held.extend_from_slice(bytes);

    let kept = if self.before_sound { FADE * 2 } else { 0 };
    let ready = self.held.len().saturating_sub(kept) / 2 * 2;
    let rest = self.held.split_off(ready);
    let ready = std::mem::replace(&mut self.held, rest);

    self.shaped(&ready, false)
  }

  /// The samples the part ends on, once no more come.
  pub fn end(mut self) -> Vec<u8> {
    let last = std::mem::take(&mut self.held);

    self.shaped(&last, self.before_sound)
  }

  fn shaped(&mut self, bytes: &[u8], ends: bool) -> Vec<u8> {
    let mut samples = samples_of(bytes).into_iter().map(f64::from).collect::<Vec<_>>();

    if self.after_sound {
      risen(&mut samples, self.passed);
    }

    if ends {
      fallen(&mut samples);
    }

    self.passed += samples.len();

    samples.iter().flat_map(|sample| (sample.round() as i16).to_le_bytes()).collect()
  }
}

/// The 16-bit samples whole in these bytes.
pub fn samples_of(bytes: &[u8]) -> Vec<i16> {
  bytes.as_chunks::<2>().0.iter().map(|sample| i16::from_le_bytes(*sample)).collect()
}

// Samples at one rate made samples at `RATE`, the same length and pitch, through their spectrum. The sound is followed
// by at least a second of silence up to a whole second, so that both rates hold a whole number of samples and what
// rings past the sound's end does not come round onto its start.
fn resampled(samples: Vec<f64>, rate: u32) -> Vec<f64> {
  if rate == RATE {
    return samples;
  }

  let (from, to) = (rate as usize, RATE as usize);
  let seconds = samples.len().div_ceil(from) + 1;
  let length = (samples.len() * to).div_ceil(from);
  let mut spectrum = samples.into_iter().map(|sample| Complex::new(sample, 0.0)).collect::<Vec<_>>();

  spectrum.resize(seconds * from, Complex::default());

  let mut planner = FftPlanner::new();

  planner.plan_fft_forward(spectrum.len()).process(&mut spectrum);

  let mut made = vec![Complex::default(); seconds * to];
  let kept = spectrum.len().min(made.len()).div_ceil(2);
  let (whole, told) = (spectrum.len(), made.len());

  made[..kept].copy_from_slice(&spectrum[..kept]);
  made[told - kept + 1..].copy_from_slice(&spectrum[whole - kept + 1..]);
  planner.plan_fft_inverse(told).process(&mut made);

  made[..length].iter().map(|sample| sample.re / whole as f64).collect()
}

/// An alert asked in a line: the sound's name, and the byte of the line's spoken words it is heard before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
  pub sound: String,
  pub place: usize,
}

/// A stretch of a line's spoken words with no alert inside it, the alerts heard before it, in order, and the `rest` of
/// the line: its words from this stretch's first to the line's last.
#[derive(Clone, Debug)]
pub struct Part<'a> {
  pub alerts: Vec<&'a Alert>,
  pub words: &'a str,
  pub rest: &'a str,
}

/// A line's spoken words cut only where an alert whose sound is among `sounds` is heard. A stretch of signs alone is no
/// part: it opens the next one, whose alerts follow its own. A line of signs alone has none.
pub fn parts<'a>(text: &'a str, placed: &[Placed], sounds: &'a BTreeMap<String, Alert>) -> Vec<Part<'a>> {
  let mut heard = BTreeMap::from([(0, vec![])]);

  for one in placed {
    if let Some(alert) = sounds.get(&one.sound) {
      heard.entry(one.place).or_insert_with(Vec::new).push(alert);
    }
  }

  let ends = heard.keys().copied().skip(1).chain([text.len()]).collect::<Vec<_>>();

  let mut parts = vec![];
  let (mut from, mut alerts) = (0, vec![]);

  for (here, end) in heard.into_values().zip(ends) {
    let words = &text[from..end];

    alerts.extend(here);

    if words.contains(char::is_alphanumeric) {
      parts.push(Part {
        alerts: std::mem::take(&mut alerts),
        words: words.trim_end(),
        rest: text[from..].trim_end(),
      });
      from = end;
    }
  }

  parts
}

/// Where the words after the first `at` characters of a caller's own spoken words begin, as a byte of those words
/// trimmed, which is how the voice is handed them; none where no words follow or the place is inside a word.
pub fn place_in_spoken(given: &str, at: usize) -> Option<usize> {
  let (cut, _) = given.char_indices().nth(at)?;
  let words = given.trim();
  let lead = given.len() - given.trim_start().len();

  opening(words, cut.saturating_sub(lead))
}

/// Where what follows the first `at` characters of a line's written words begins in `spoken`, the words the engine
/// derived from the whole line with these names, as a byte of them. None where no words follow, and where the words
/// derived from the part before are not what `spoken` opens with, or end inside one of its words, since a sound placed
/// by them would be heard in the wrong place.
pub fn place_in_text(
  text: &str,
  at: usize,
  spoken: &str,
  language: Language,
  names: &[VoiceName],
) -> Option<usize> {
  let (cut, _) = text.char_indices().nth(at)?;
  let script = finished_script(&spoken_script(&text[..cut]));
  let conversion = convert::convert(&script, language, names).ok()?;
  let before = mechanical(&conversion, language).ok()?.words;

  if spoken.starts_with(&before) { opening(spoken, before.len()) } else { None }
}

// Where the words from the byte `from` on begin: past the signs closing the word before, then past white space. None
// inside a word, a number or an abbreviation, and where no letter or digit follows.
fn opening(words: &str, from: usize) -> Option<usize> {
  let (before, after) = words.split_at_checked(from)?;
  let rest = if before.ends_with(char::is_alphanumeric) {
    let past = after.trim_start_matches(|sign: char| !sign.is_whitespace() && !sign.is_alphanumeric());

    if past.starts_with(char::is_alphanumeric) {
      return None;
    }

    past
  } else {
    let mut left = before.chars();

    if left.next_back().is_some_and(|sign| binds(left.as_str(), sign, after)) {
      return None;
    }

    after
  }
  .trim_start();

  rest.contains(char::is_alphanumeric).then(|| words.len() - rest.len())
}

// Whether a sign makes one word or one number of what stands on its two sides, as in "24/7", "R&D", "3~5" and an
// address.
fn binds(before: &str, sign: char, after: &str) -> bool {
  match sign {
    '\'' | '\u{2019}' | '-' | '_' | '/' | '&' | '@' => {
      before.ends_with(char::is_alphanumeric) && after.starts_with(char::is_alphanumeric)
    }
    '.' if abbreviates(before, after) => true,
    '.' | ',' | ':' | '~' => before.ends_with(char::is_numeric) && after.starts_with(char::is_numeric),
    _ => false,
  }
}

// Whether a full stop with no space after it stands inside an abbreviation, a file's name or an address, as in "U.S.",
// "Ph.D." and "No.5", between a letter or a figure and a small letter, as in "main.rs" and "h264.mp4", and between
// capitals another follows, as in "README.MD". A sentence closed with no space after it reads the same where a small
// letter follows it, where it closes on a Latin letter and a figure follows, on a single one and another follows, or on
// a capital and two follow.
fn abbreviates(before: &str, after: &str) -> bool {
  let mut left = before.chars();
  let mut right = after.chars();
  let (Some(last), Some(next)) = (left.next_back(), right.next()) else { return false };

  if next.is_lowercase() {
    return last.is_alphanumeric();
  }

  if !is_cased(last) {
    return false;
  }

  let (earlier, later) = (left.next_back(), right.next());
  let initial = !earlier.is_some_and(char::is_alphanumeric);

  next.is_numeric()
    || is_cased(next) && (initial || later == Some('.'))
    || last.is_uppercase() && next.is_uppercase() && later.is_some_and(char::is_uppercase)
    || earlier == Some('.') && next.is_alphanumeric()
}

// Whether a letter is of a script that writes capitals, as the Latin one does and Hangul does not.
fn is_cased(letter: char) -> bool {
  letter.is_lowercase() || letter.is_uppercase()
}
