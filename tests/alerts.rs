//! The alert sounds joined into a spoken line (`src/speech/alerts.rs`): a voice folder's files read, made to stand
//! beside speech and matched to its loudness, and the place in the spoken words one is heard at. Every sound here is a
//! tone the test makes.

use std::f64::consts::{SQRT_2, TAU};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use bmo_voice::script::convert::convert;
use bmo_voice::script::reading::{Language, VoiceName};
use bmo_voice::script::spoken::{finished_script, spoken_script};
use bmo_voice::speech::alerts::{
  Alert, Joined, RATE, named, place_in_spoken, place_in_text, samples_of, settled,
};

use crate::support::DataRoot;

const TONE: f64 = 440.0;

pub(crate) fn tone(rate: u32, seconds: f64, height: f64) -> Vec<f64> {
  (0..(f64::from(rate) * seconds) as usize)
    .map(|at| height * (TAU * TONE * at as f64 / f64::from(rate)).sin())
    .collect()
}

pub(crate) fn pcm(samples: &[f64]) -> Vec<i16> {
  samples.iter().map(|sample| (sample * 32_767.0) as i16).collect()
}

pub(crate) fn write(file: &Path, rate: u32, channels: &[&[f64]]) {
  let spec = hound::WavSpec {
    channels: channels.len() as u16,
    sample_rate: rate,
    bits_per_sample: 16,
    sample_format: hound::SampleFormat::Int,
  };
  let mut writer = hound::WavWriter::create(file, spec).expect("a WAV");

  for at in 0..channels[0].len() {
    for channel in channels {
      writer.write_sample((channel[at] * 32_767.0) as i16).expect("a sample is written");
    }
  }

  writer.finalize().expect("the WAV is whole");
}

fn height(samples: &[i16]) -> f64 {
  samples.iter().map(|sample| f64::from(sample.unsigned_abs())).fold(0.0, f64::max) / 32_768.0
}

fn rises(samples: &[i16]) -> usize {
  samples.windows(2).filter(|pair| pair[0] < 0 && pair[1] >= 0).count()
}

fn near(found: f64, meant: f64) {
  assert!((found - meant).abs() < meant * 0.02, "{found} is not near {meant}");
}

#[test]
fn a_file_of_another_rate_and_two_channels_keeps_its_length_and_pitch() {
  let root = DataRoot::new("alert_rates");

  for rate in [48_000, 44_100, 16_000] {
    let file = root.0.join(format!("{rate}.wav"));
    let sound = tone(rate, 0.5, 0.4);

    write(&file, rate, &[&sound, &vec![0.0; sound.len()]]);

    let heard = Alert::read(&file).expect("the file reads").beside(&[]);

    assert_eq!(heard.len(), RATE as usize / 2, "{rate} Hz");
    assert!(rises(&heard).abs_diff(TONE as usize / 2) <= 1, "{rate} Hz: {}", rises(&heard));
  }
}

#[test]
fn an_alert_is_as_loud_as_the_speech_it_is_heard_with() {
  let root = DataRoot::new("alert_loudness");
  let file = root.0.join("done.wav");

  write(&file, RATE, &[&tone(RATE, 0.5, 0.05)]);

  let alert = Alert::read(&file).expect("the file reads");
  let mut speech = tone(RATE, 0.5, 0.3);

  // A pause as long as the words is no part of how loud they are.
  speech.extend(vec![0.0; speech.len()]);

  near(height(&alert.beside(&pcm(&speech))), 0.3);
  near(height(&alert.beside(&vec![0; 4_800])), 0.1 * SQRT_2);
}

// The peak of a tone this many decibels under the full scale.
pub(crate) fn under(decibels: f64) -> f64 {
  10.0_f64.powf(-decibels / 20.0) * SQRT_2
}

#[test]
fn speech_is_settled_once_enough_of_it_sounds_loud_enough() {
  let speech = |stretches: &[(f64, f64)]| {
    let samples = stretches.iter().flat_map(|&(seconds, height)| tone(RATE, seconds, height));

    settled(&pcm(&samples.collect::<Vec<_>>()))
  };
  let (loud, quiet) = (under(16.0), under(46.0));

  assert!(!speech(&[(0.35, loud)]));
  assert!(!speech(&[(1.0, 0.0)]));
  assert!(speech(&[(0.3, 0.0), (0.5, loud)]));
  assert!(!speech(&[(0.6, quiet)]), "a quiet opening may yet grow louder");
  assert!(!speech(&[(0.6, quiet), (0.35, loud)]));
  assert!(speech(&[(0.6, quiet), (0.4, loud)]));
}

#[test]
fn sounds_that_do_not_rest_at_nothing_are_joined_with_no_step_between_them() {
  let root = DataRoot::new("alert_joins");
  let file = root.0.join("flat.wav");
  let fade = RATE as usize / 200;

  write(&file, RATE, &[&vec![0.3; 4_800]]);

  let alert = Alert::read(&file).expect("the file reads").beside(&vec![9_000; 9_600]);

  // The middle part is shorter than one fade, and the pieces cut samples in two.
  for (long, piece) in [(9_600, 4_801), (72, 1), (9_600, 239), (150, 7)] {
    let parts = [(9_600, false, true), (long, true, true), (9_600, true, false)];
    let mut line = vec![];

    for (samples, after, before) in parts {
      let spoken = vec![9_000_i16; samples].into_iter().flat_map(i16::to_le_bytes).collect::<Vec<_>>();
      let mut joined = Joined::new(after, before);
      let mut heard = spoken.chunks(piece).flat_map(|piece| joined.push(piece)).collect::<Vec<_>>();

      heard.extend(joined.end());
      assert_eq!(heard.len(), spoken.len());

      if after {
        line.extend(&alert);
      }

      line.extend(samples_of(&heard));
    }

    let steepest = line.windows(2).map(|pair| pair[0].abs_diff(pair[1])).max().expect("a line");

    assert!(usize::from(steepest) <= 9_000 / fade + 2, "{long} samples: a step of {steepest}");
    assert_eq!((line[0], line[line.len() - 1]), (9_000, 9_000), "the line's own ends stand");
  }
}

#[test]
fn an_alert_beside_loud_speech_stays_under_the_peak() {
  let root = DataRoot::new("alert_peak");
  let file = root.0.join("click.wav");
  let mut click = tone(RATE, 0.5, 0.05);

  click[100] = 0.8;
  write(&file, RATE, &[&click]);

  let alert = Alert::read(&file).expect("the file reads");

  near(height(&alert.beside(&pcm(&tone(RATE, 0.5, 0.9)))), 0.9);
}

#[test]
fn a_sound_that_cannot_be_heard_is_left_out_alone() {
  let root = DataRoot::new("alert_files");
  let folder = root.0.as_path();

  std::fs::write(
    folder.join("voice.toml"),
    r#"engine = "openai-speech"

[alerts]
done = "alerts/done.wav"
long = "alerts/long.wav"
silent = "alerts/silent.wav"
text = "voice.toml"
missing = "alerts/missing.wav"
"#,
  )
  .expect("the voice is declared");
  std::fs::create_dir(folder.join("alerts")).expect("the folder is made");
  write(&folder.join("alerts/done.wav"), RATE, &[&tone(RATE, 2.0, 0.3)]);
  write(&folder.join("alerts/long.wav"), RATE, &[&tone(RATE, 2.1, 0.3)]);
  write(&folder.join("alerts/silent.wav"), RATE, &[&[0.0; 4_800]]);

  let alerts = named(folder, ["done", "long", "silent", "text", "missing", "unnamed"]);

  assert_eq!(alerts.keys().collect::<Vec<_>>(), ["done"]);
}

#[test]
fn an_alert_file_is_read_from_inside_the_voices_folder_alone() {
  let root = DataRoot::new("alert_outside");
  let folder = root.0.join("voice");
  let outside = root.0.join("outside.wav");

  std::fs::create_dir(&folder).expect("the folder is made");
  write(&outside, RATE, &[&tone(RATE, 0.2, 0.3)]);
  write(&folder.join("inside.wav"), RATE, &[&tone(RATE, 0.2, 0.3)]);
  symlink(&outside, folder.join("leaving.wav")).expect("a link out of the folder");
  symlink("inside.wav", folder.join("staying.wav")).expect("a link inside the folder");
  std::fs::write(
    folder.join("voice.toml"),
    format!(
      r#"[alerts]
inside = "./inside.wav"
staying = "staying.wav"
leaving = "leaving.wav"
above = "../outside.wav"
back = "../voice/inside.wav"
absolute = {:?}
"#,
      folder.join("inside.wav")
    ),
  )
  .expect("the voice is declared");

  let alerts = named(&folder, ["inside", "staying", "leaving", "above", "back", "absolute"]);

  assert_eq!(alerts.keys().collect::<Vec<_>>(), ["inside", "staying"]);
}

#[test]
fn a_short_sound_in_a_file_past_the_size_kept_is_left_out() {
  let root = DataRoot::new("alert_size");
  let channel = tone(48_000, 1.9, 0.3);

  std::fs::write(root.0.join("voice.toml"), "[alerts]\nwide = \"wide.wav\"\n")
    .expect("the voice is declared");
  write(&root.0.join("wide.wav"), 48_000, &[channel.as_slice(); 24]);

  assert!(named(&root.0, ["wide"]).is_empty());
}

#[test]
fn a_named_pipe_is_left_out_unopened() {
  let root = DataRoot::new("alert_pipe");
  let folder = root.0.clone();
  let pipe = CString::new(folder.join("pipe.wav").as_os_str().as_bytes()).expect("a path");

  std::fs::write(folder.join("voice.toml"), "[alerts]\npipe = \"pipe.wav\"\n")
    .expect("the voice is declared");
  // SAFETY: the path is a C string that outlives the call.
  assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0, "the pipe is made");

  // Opening a pipe nobody writes to never returns, so it is read on a thread of its own.
  let (tell, told) = mpsc::channel();

  std::thread::spawn(move || tell.send(named(&folder, ["pipe"]).is_empty()));

  assert_eq!(told.recv_timeout(Duration::from_secs(10)), Ok(true));
}

#[test]
fn a_voice_that_names_no_alerts_gives_none() {
  let root = DataRoot::new("alert_none");

  std::fs::write(root.0.join("voice.toml"), "engine = \"openai-speech\"\n").expect("the voice is declared");

  assert!(named(&root.0, ["done"]).is_empty());
}

// What follows the place of `marked` in the words the engine says for a line, none where it has no place.
fn heard_before(text: &str, marked: &str, language: Language, names: &[VoiceName]) -> Option<String> {
  let at = text[..text.find(marked).expect("the words stand in the line")].chars().count();
  let script = finished_script(&spoken_script(text));
  let spoken = convert(&script, language, names).expect("the line converts").line.trim().to_owned();

  place_in_text(text, at, &spoken, language, names).map(|place| spoken[place..].to_owned())
}

#[test]
fn a_place_in_written_words_is_found_in_the_words_said_for_them() {
  let names = [VoiceName {
    written: "Orbit".to_owned(),
    ko: "오르빗".to_owned(),
    en: String::new(),
  }];
  let after = |text, marked| heard_before(text, marked, Language::Ko, &names);

  assert_eq!(
    after("Orbit 오류 12개를 고쳤습니다. 지금 배포할까요?", "지금").as_deref(),
    Some("지금 배포할까요?")
  );
  assert_eq!(after("다 됐습니다.\n\n- **배포할까요?**", "배포").as_deref(), Some("배포할까요?"));
  assert_eq!(after("## 다 됐습니다.", "다").as_deref(), Some("다 됐습니다."));
  assert_eq!(after("다 됐습니다. 배포할까요?", ". 배포").as_deref(), Some("배포할까요?"));
  assert_eq!(after("U.S. 시장", "시장").as_deref(), Some("시장"));
}

#[test]
fn a_place_the_words_before_do_not_settle_is_none() {
  let after = |text, marked, language| heard_before(text, marked, language, &[]);

  // The part before closes on the sentence saying its address is attached, which the whole line closes on instead.
  assert_eq!(
    after("문서는 https://example.com/a 입니다. 지금 배포할까요?", "지금", Language::Ko),
    None
  );
  // A title takes its particle from what follows it, so the part before ends inside the word said.
  assert_eq!(after("**결과:** 다 됐습니다.", "다", Language::Ko), None);
  assert_eq!(place_in_text("Done.", 5, "Done.", Language::En, &[]), None);
  assert_eq!(after("U.S. 시장", "S.", Language::Ko), None);
}

#[test]
fn a_place_in_a_callers_spoken_words_counts_from_the_words_trimmed() {
  assert_eq!(place_in_spoken("  됐어요. 할까요?", 0), Some(0));
  assert_eq!(place_in_spoken("  됐어요. 할까요?", 7), Some("됐어요. ".len()));
  assert_eq!(place_in_spoken("Done. ", 5), None);
  assert_eq!(place_in_spoken("Done.", 9), None);
}

// What follows the place `|` marks in a caller's own spoken words, none where it has no place.
fn spoken_after(marked: &str) -> Option<String> {
  let at = marked.find('|').expect("the place is marked");
  let given = marked.replace('|', "");

  place_in_spoken(&given, marked[..at].chars().count()).map(|place| given.trim()[place..].to_owned())
}

#[test]
fn a_place_inside_a_word_a_number_or_an_abbreviation_is_none() {
  let placed = [
    "배포|할까요?",
    "don|'t",
    "don'|t",
    "don\u{2019}|t",
    "well|-known",
    "well-|known",
    "snake_|case",
    "3|.5",
    "3.|5",
    "1,|000",
    "10:|30",
    "U.|S. next",
    "e.|g. this",
    "Ph.|D. next",
    "U.S.|의 시장",
    "U.S.|3",
    "No.|5",
    "24/|7",
    "1/|2",
    "and/|or",
    "오전/|오후",
    "R&|D",
    "me@|example.com",
    "example.|com",
    "main.|rs",
    "됐어요.|next",
  ]
  .into_iter()
  .chain(WRITTEN_ON)
  .filter_map(|marked| Some((marked, spoken_after(marked)?)))
  .collect::<Vec<_>>();

  assert!(placed.is_empty(), "{placed:#?}");
  assert_eq!(heard_before("Open 24/7 now", "7", Language::En, &[]), None);
}

// Files' names, an address and a span of days, whose place stands inside them in a line's written words too.
const WRITTEN_ON: [&str; 6] =
  ["보고서.|pdf", "file2.|txt", "h264.|mp4", "s3.|example.com", "README.|MD", "3~|5일"];

#[test]
fn a_place_inside_a_files_name_an_address_or_a_span_of_the_written_words_is_none() {
  let placed = WRITTEN_ON
    .into_iter()
    .filter_map(|marked| {
      let (_, after) = marked.split_once('|')?;

      Some((marked, heard_before(&marked.replace('|', ""), after, Language::En, &[])?))
    })
    .collect::<Vec<_>>();

  assert!(placed.is_empty(), "{placed:#?}");
}

#[test]
fn a_place_at_the_signs_closing_a_word_is_the_next_words() {
  for (marked, words) in [
    ("배포할까요|? 네", "네"),
    ("배포할까요?| 네", "네"),
    ("배포할까요? |네", "네"),
    ("(Done|.) Next", "Next"),
    ("Done.|Next", "Next"),
    ("Done. |next", "next"),
    ("네~|다음", "다음"),
    ("됐습니다.|API", "API"),
    ("README.|Next", "Next"),
    ("OK.|I will", "I will"),
    ("24/7 |now", "now"),
    ("됐습니다.|다음", "다음"),
    ("됐습니다.|3개", "3개"),
    ("Done.|네.", "네."),
    ("됐습니다.네.|다음", "다음"),
    ("U.S.| 시장", "시장"),
    ("U.S|. 시장", "시장"),
    ("Done: |\"next\"", "\"next\""),
  ] {
    assert_eq!(spoken_after(marked).as_deref(), Some(words), "{marked}");
  }

  for marked in ["배포할까요|?", "Done.| ...", "Done|"] {
    assert_eq!(spoken_after(marked), None, "{marked}");
  }
}
