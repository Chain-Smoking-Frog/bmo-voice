//! A synthesis's speaking, run apart from the call that took it in, to its end.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::briefings::brief;
use super::syntheses::{Words, keep_record, record};
use super::{Refused, Served, speech_services};
use crate::context::{Clocks, Context, Reads, Wait};
use crate::events::{BRIEFING_SOUNDING, Events, SYNTHESIS_ENDED, SYNTHESIS_SOUNDING, Writing};
use crate::script::reading::Language;
use crate::speech::alerts::{self, Alert, Joined, Part, Placed, samples_of};
use crate::speech::growing::Sounding;
use crate::speech::{api, node, synth};
use crate::store::syntheses::SpokenFrom;
use crate::store::{self, voices};
use crate::wire::{SoundTimings, SpeechKind, SynthesisState, WaitOn};

// The most sound a line held whole until its OGG is made runs, half an hour of 24 kHz mono 16-bit sound.
const MOST_HELD_SOUND: usize = 30 * 60 * 24_000 * 2;

// Files removed as this goes.
struct Unkept(Vec<PathBuf>);

impl Drop for Unkept {
  fn drop(&mut self) {
    for file in &self.0 {
      let _ = std::fs::remove_file(file);
    }
  }
}

// A line asked of a registered speech service: the service, and whom it is used for.
pub(super) struct ByService {
  pub(super) served: Served,
  pub(super) person: Option<i64>,
  pub(super) id: i64,
}

impl ByService {
  fn wait(&self) -> Wait {
    Wait {
      on: WaitOn::Speech,
      said: format!("asked of the speech service {}", self.id),
    }
  }
}

// The words a synthesis taken in without them, its name table not answering then, is spoken with (docs/boundary-api.md,
// 「How the engine derives the spoken words」): the conversion's own, made once the table answers, the name table asked
// again as the policy paces it. They are kept as the synthesis's own with what the conversion gave; what the line waits
// on is told as the synthesis's wait. A line whose tries are spent answers why the last one failed.
async fn converted_words(context: &Context, id: i64, words: &Words) -> Result<String, String> {
  let mut told = |why: &str| {
    eprintln!("voice: synthesis {id} waits on its spoken words: {why}");
    context.waits.set(id, Wait::words(why));
  };
  let conversion =
    crate::speech::spoken::converted_again(context, words.language, &words.text, &mut told).await?;
  let made = crate::speech::spoken::mechanical(&conversion, words.language).map_err(|why| match why {
    crate::speech::spoken::Unspeakable::TooLong => {
      format!("the converted words run past {} characters", crate::speech::spoken::MOST_SPOKEN)
    }
    crate::speech::spoken::Unspeakable::Unfilled(why) => {
      format!("the spoken words could not be converted: {why}")
    }
  })?;
  let held = record(&conversion, made.found.map(|found| found.to_string()), Some(SpokenFrom::Code));

  keep_record(context, id, &held).await;

  if let Err(why) = store::syntheses::set_spoken(&context.db, id, &made.words).await {
    eprintln!("voice: synthesis {id}'s spoken words were not kept: {why}");
  }

  Ok(made.words)
}

// A line's speaking run apart from the answer, a task of the service's one runtime, which every waiting line shares;
// its stop signal stands before the task does, and a briefing's end is kept and told as its synthesis ends. A plain
// synthesis is held by its caller's reads; a briefing's is the room's and has no caller's clock.
pub(super) fn speak_apart(
  context: Arc<Context>,
  events: Events,
  synthesis: i64,
  briefing: Option<i64>,
  voice: voices::VoiceRow,
  words: Words,
) {
  let stop = context.stops.watch(synthesis);

  // Named before the speaking first tells it, so no read finds a synthesis that has not ended waiting on nothing.
  let first = match words.spoken {
    Some(_) => match &words.by {
      Some(by) => Some(by.wait()),
      None => first_wait(&voice),
    },
    None => Some(Wait::words(crate::speech::spoken::CONVERTING)),
  };

  if let Some(wait) = first {
    context.waits.set(synthesis, wait);
  }

  match briefing {
    Some(briefing) => {
      tokio::spawn(brief(context, events, briefing, synthesis, voice, words, stop));
    }
    None => {
      tokio::spawn(async move {
        speak(context, events, synthesis, voice, words, stop, HeldBy::Held).await;
      });
    }
  }
}

// What a line whose spoken words stand waits on first: its voice's speech API. A voice with none fails as it is
// spoken, which tells why.
fn first_wait(voice: &voices::VoiceRow) -> Option<Wait> {
  api::of(voice).ok().map(|speech| Wait::speech(&speech.address))
}

// Whether a synthesis is held by its caller's reads, and so ends once its caller is gone.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HeldBy {
  Held,
  Room,
}

// How a synthesis's speaking came to its end: its own, its stop, or its caller gone.
enum Ended {
  Own,
  Stopped,
  CallerGone,
}

// One synthesis spoken unless its stop signal or its caller's clock comes first: either drops its speaking where it
// stands, the derivation or the call of its speech API, and closes that call. The stop's own route has written and
// told its end; a caller gone fails the synthesis here, saying so. Answers whether it ran to its own end.
pub(super) async fn speak(
  context: Arc<Context>,
  events: Events,
  id: i64,
  voice: voices::VoiceRow,
  words: Words,
  stop: CancellationToken,
  caller: HeldBy,
) -> bool {
  let ended = tokio::select! {
    () = speak_line(&context, events.clone(), id, voice, words) => Ended::Own,
    () = stop.cancelled() => Ended::Stopped,
    () = caller_gone(&context.clocks, &context.reads, id), if caller == HeldBy::Held => Ended::CallerGone,
  };

  context.stops.forget(id);
  context.reads.forget(id);

  let caller_gone = match ended {
    Ended::Own => return true,
    Ended::Stopped => false,
    Ended::CallerGone => true,
  };

  let stood = context.waits.stood(id);

  context.waits.clear(id);

  if caller_gone {
    let why = gone(&context.clocks);

    failed(&context, events, id, stood.as_deref(), &why).await;
  } else {
    eprintln!("voice: synthesis {id} stopped{}", standing(stood.as_deref()));
  }

  false
}

// Why work its caller no longer reads failed.
pub(super) fn gone(clocks: &Clocks) -> String {
  format!("its caller has gone, not having read it for {}", node::span(clocks.caller_gone))
}

// Ends once the caller of the synthesis or transcription `reads` knows by `id` has not read it for the caller's
// clock, counted from its last read.
pub(super) async fn caller_gone(clocks: &Clocks, reads: &Reads, id: i64) {
  loop {
    let now = clocks.now();
    let due = reads.last(id).unwrap_or(now) + clocks.caller_gone;

    if now >= due {
      return;
    }

    clocks.until(due).await;
  }
}

// Where a synthesis stood as it ended, as its journal line names it after its end's word; nothing where it waited on
// nothing or its reason says it all.
pub(super) fn standing(stood: Option<&str>) -> String {
  stood.map(|stood| format!(" {stood}")).unwrap_or_default()
}

// A synthesis failed with its reason, written to the journal with where it stood and, where it had not ended
// meanwhile, told as its end under the same hold of the event log as its failure is written.
pub(super) async fn failed(context: &Context, events: Events, id: i64, stood: Option<&str>, why: &str) {
  eprintln!("voice: synthesis {id} failed{}: {why}", standing(stood));

  let writing = events.write().await;

  match store::syntheses::fail(&context.db, id, why).await {
    Ok(true) => {
      let _ = ended_synthesis(&writing, &context.db, id).await;
    }
    Ok(false) => {}
    Err(why) => eprintln!("voice: synthesis {id}'s failure was not written: {why}"),
  }
}

// One synthesis spoken by its voice's speech API, its state, what it waits on and the event of its end told as they
// come. A synthesis that ended meanwhile, stopped, takes no state and tells no end of its own.
async fn speak_line(context: &Context, events: Events, id: i64, voice: voices::VoiceRow, words: Words) {
  let text = match &words.spoken {
    Some(spoken) => spoken.clone(),
    None => match converted_words(context, id, &words).await {
      Ok(derived) => derived,
      Err(why) => {
        context.waits.clear(id);

        return failed(context, events, id, None, &why).await;
      }
    },
  };
  let out = sound_path(context, id);
  if let Some(folder) = out.parent().map(std::path::Path::to_path_buf) {
    let _ = tokio::fs::create_dir_all(folder).await;
  }

  let spoken = match &words.by {
    Some(by) => speak_by_service(by, &events, id, words.language, &text, &out).await,
    None => speak_by_voice(context, &events, id, &voice, &text, &words.alerts, &out).await,
  };

  context.waits.clear(id);

  let Spoken { address, sound } = match spoken {
    Ok(spoken) => spoken,
    Err(why) => return failed(context, events, id, None, &why).await,
  };
  let duration_ms = match synth::sound_seconds(&out).await {
    Ok(seconds) => Some((seconds * 1_000.0).round().max(0.0) as i64),
    Err(why) => {
      drop(sound);

      return failed(context, events, id, None, &why).await;
    }
  };

  let writing = events.write().await;

  match store::syntheses::set_state(&context.db, id, SynthesisState::Done, duration_ms).await {
    Ok(true) => {
      let sound_ms = duration_ms.unwrap_or_default();

      eprintln!("voice: synthesis {id} done by {address}: {sound_ms} ms of sound");

      let _ = ended_synthesis(&writing, &context.db, id).await;

      sound.finish();
    }
    Ok(false) => {}
    Err(why) => eprintln!("voice: synthesis {id} was spoken but its state was not written: {why}"),
  }
}

// A line's sound kept at its place, what said it, and the writer a reader of the growing file follows
// until it is finished.
struct Spoken {
  address: String,
  sound: Sounding,
}

// The line said by its voice's speech API, with the alerts its voice's folder gives joined into it. Where the folder
// gives none, the line is of signs alone or it cannot be made with them, it is said without.
async fn speak_by_voice(
  context: &Context,
  events: &Events,
  id: i64,
  voice: &voices::VoiceRow,
  text: &str,
  placed: &[Placed],
  out: &std::path::Path,
) -> Result<Spoken, String> {
  let sounds = alert_sounds(voice, placed).await;
  let parts = if sounds.is_empty() { vec![] } else { alerts::parts(text, placed, &sounds) };

  if !parts.is_empty() {
    match speak_with_alerts(context, events, id, voice, &parts, out).await {
      Ok(spoken) => return Ok(spoken),
      Err(Unjoined::Failed(why)) => return Err(why),
      Err(Unjoined::Alone(why)) => {
        eprintln!("voice: synthesis {id} is spoken without its alerts: {why}");
      }
    }
  }

  speak_by_api(context, events, id, voice, text, out).await
}

// The sounds of a line's alerts, read from its voice's folder for the line.
async fn alert_sounds(voice: &voices::VoiceRow, placed: &[Placed]) -> BTreeMap<String, Alert> {
  if placed.is_empty() {
    return BTreeMap::new();
  }

  let folder = PathBuf::from(&voice.checkpoint);
  let names = placed.iter().map(|one| one.sound.clone()).collect::<Vec<_>>();

  tokio::task::spawn_blocking(move || alerts::named(&folder, names.iter().map(String::as_str)))
    .await
    .expect("reading an alert's file does not panic")
}

// The speech API a line is asked of and its key, the line told as speaking.
async fn asking(
  context: &Context,
  id: i64,
  voice: &voices::VoiceRow,
) -> Result<(api::Speech, Option<String>), String> {
  let speech = api::of(voice)?;

  context.waits.set(id, Wait::speech(&speech.address));
  eprintln!("voice: synthesis {id} asked of the speech API at {}", speech.address);

  let _ = store::syntheses::set_state(&context.db, id, SynthesisState::Speaking, None).await;
  let key = speech.key(&context.settings).map_err(|why| why.to_string())?;

  Ok((speech, key))
}

// What each stage took up to a line's first sound, as the speech API told it, and the whole of it since it was asked.
fn timings_of(answering: &api::Answering, asked: std::time::Instant) -> SoundTimings {
  let told: SoundTimings = answering
    .timing
    .as_deref()
    .and_then(|said| serde_json::from_str(said).ok())
    .unwrap_or_default();

  SoundTimings {
    asked_ms: Some(asked.elapsed().as_millis() as i64),
    ..told
  }
}

// Why a line was not made with its alerts: its own failure, or one after which it is said without them.
enum Unjoined {
  Failed(String),
  Alone(String),
}

// The bytes a second of bare samples takes.
const SECOND: usize = alerts::RATE as usize * 2;

// The samples an alert's loudness is matched to: the last ten seconds of speech before it.
const MATCHED: usize = alerts::RATE as usize * 10;

// The alerts of one place as bare samples, one after another, as loud as `speech`.
fn alert_bytes(alerts: &[&Alert], speech: &[i16]) -> Vec<u8> {
  alerts
    .iter()
    .flat_map(|alert| alert.beside(speech))
    .flat_map(i16::to_le_bytes)
    .collect()
}

fn unwritten(why: std::io::Error) -> String {
  format!("the line's sound could not be written: {why}")
}

// Speech written on to a growing line: into its file, the samples its OGG is made from and the last speech `said`,
// which the next alert's loudness is matched to.
async fn heard_on(
  sound: &mut Sounding,
  samples: &mut Vec<u8>,
  said: &mut Vec<i16>,
  speech: &[u8],
) -> Result<(), Unjoined> {
  if samples.len() + speech.len() > MOST_HELD_SOUND {
    return Err(Unjoined::Alone("the sound is too long to be joined".to_owned()));
  }

  sound.write(speech).await.map_err(|why| Unjoined::Failed(unwritten(why)))?;
  samples.extend_from_slice(speech);
  said.extend(samples_of(speech));
  said.drain(..said.len().saturating_sub(MATCHED));

  Ok(())
}

// Words of a line asked of its voice's speech API as bare samples: the answer once 50 ms of its sound came, and those
// first bytes. An answer in another form, or one that ends or breaks off sooner, is none.
async fn samples_begun(
  context: &Context,
  speech: &api::Speech,
  key: Option<&str>,
  words: &str,
) -> Result<(api::Answering, Vec<u8>), String> {
  let line = api::Line {
    model: &speech.model,
    voice: &speech.voice,
    input: words,
    passage: None,
  };
  let mut answering = api::speak(&context.clocks, &speech.address, key, &line, api::SoundFormat::Pcm)
    .await
    .map_err(|why| why.why)?;
  let first = answering.opening_samples(&context.clocks).await.map_err(|why| why.why)?;

  Ok((answering, first))
}

// The line asked of its voice's speech API a part at a time as bare samples, each part's alerts written before it once
// the first 50 ms of its own sound came: a WAV grows that readers follow, and the line's OGG is made at its place from
// the whole of it. An alert opening the line waits until the speech after it tells how loud it is, a second of it at most, and takes
// that loudness; a later one takes that of the speech before it. What is joined rises and falls at the joins.
// Where a part after the first never comes to those 50 ms, the rest of the line is asked as one and goes on in the same
// sound with no further alert. A first part or a rest that never comes to them leaves the line to be said whole
// without its alerts, and a sound that breaks off past them fails the line, but for a first part whose opening alert
// still waits for its loudness, which leaves it to be said whole too.
async fn speak_with_alerts(
  context: &Context,
  events: &Events,
  id: i64,
  voice: &voices::VoiceRow,
  parts: &[Part<'_>],
  out: &std::path::Path,
) -> Result<Spoken, Unjoined> {
  let (speech, key) = asking(context, id, voice).await.map_err(Unjoined::Failed)?;
  let asked = std::time::Instant::now();
  let failed = |why: std::io::Error| Unjoined::Failed(unwritten(why));
  let header =
    speech_services::endless_wav().map_err(|why| Unjoined::Failed(format!("no WAV was begun: {why}")))?;
  let mut growing: Option<Sounding> = None;
  let mut samples = Vec::new();
  let mut said = Vec::new();

  for (at, part) in parts.iter().enumerate() {
    let mut before = part.alerts.as_slice();
    let mut last = at + 1 == parts.len();
    let begun = match samples_begun(context, &speech, key.as_deref(), part.words).await {
      Err(why) if growing.is_some() => {
        eprintln!("voice: synthesis {id} says the rest of its line without alerts: {why}");
        before = &[];
        last = true;

        samples_begun(context, &speech, key.as_deref(), part.rest).await
      }
      begun => begun,
    };
    let (mut answering, mut piece) = begun.map_err(Unjoined::Alone)?;
    let mut joined = Joined::new(growing.is_some() || !before.is_empty(), !last);

    let sound = match &mut growing {
      Some(sound) => {
        let alerts = alert_bytes(before, &said);

        sound.write(&alerts).await.map_err(failed)?;
        samples.extend_from_slice(&alerts);

        sound
      }
      None => {
        while !before.is_empty() && piece.len() < SECOND && !alerts::settled(&samples_of(&piece)) {
          let next = answering.next(&context.clocks).await;
          let Some(bytes) = next.map_err(|why| Unjoined::Alone(why.why))? else { break };

          piece.extend_from_slice(&bytes);
        }

        samples = alert_bytes(before, &samples_of(&piece));

        let mut sound = context.sounds.begin(id, &out.with_extension("wav")).await.map_err(failed)?;

        sound.pass();
        sound.write(&[header.as_slice(), &samples].concat()).await.map_err(failed)?;
        told_sounding(context, events, id, &timings_of(&answering, asked)).await;

        growing.insert(sound)
      }
    };

    let mut coming = Some(axum::body::Bytes::from(piece));

    while let Some(bytes) = coming {
      heard_on(sound, &mut samples, &mut said, &joined.push(&bytes)).await?;

      let next = answering.next(&context.clocks).await;

      coming = next.map_err(|why| Unjoined::Failed(why.why))?;
    }

    heard_on(sound, &mut samples, &mut said, &joined.end()).await?;

    if last {
      break;
    }
  }

  let mut sound = growing.expect("a line has a part");

  kept_whole(context, &samples, &mut sound, out, &unwritten)
    .await
    .map_err(Unjoined::Alone)?;

  Ok(Spoken {
    address: format!("the speech API at {}", speech.address),
    sound,
  })
}

// The line asked of its voice's speech API and its answer written to `out` as it comes; the synthesis is told
// sounding as its first sound stands. A failure after the first sound removes the file. No card is asked for it here.
async fn speak_by_api(
  context: &Context,
  events: &Events,
  id: i64,
  voice: &voices::VoiceRow,
  text: &str,
  out: &std::path::Path,
) -> Result<Spoken, String> {
  let (speech, key) = asking(context, id, voice).await?;
  let asked = std::time::Instant::now();
  let mut answering = api::speak(
    &context.clocks,
    &speech.address,
    key.as_deref(),
    &api::Line {
      model: &speech.model,
      voice: &speech.voice,
      input: text,
      passage: None,
    },
    api::SoundFormat::Opus,
  )
  .await
  .map_err(|why| why.to_string())?;
  let unwritten = |why: std::io::Error| format!("the speech API's sound could not be written: {why}");
  let mut sound = context.sounds.begin(id, out).await.map_err(unwritten)?;

  sound.write(&answering.first).await.map_err(unwritten)?;

  told_sounding(context, events, id, &timings_of(&answering, asked)).await;

  while let Some(bytes) = answering.next(&context.clocks).await.map_err(|why| why.to_string())? {
    sound.write(&bytes).await.map_err(unwritten)?;
  }

  Ok(Spoken {
    address: format!("the speech API at {}", speech.address),
    sound,
  })
}

// The line said by the registered service and heard as it comes: a WAV grows that readers follow, and the line's OGG
// is made at its place from the whole of it once the service ends. The WAV goes with the writer.
async fn speak_by_service(
  by: &ByService,
  events: &Events,
  id: i64,
  language: Language,
  text: &str,
  out: &std::path::Path,
) -> Result<Spoken, String> {
  let context = &by.served.context;
  let reached = speech_services::used(&by.served, by.person, by.id, SpeechKind::Speech)
    .await
    .map_err(|refused| refused.error)?;

  context.waits.set(id, by.wait());
  eprintln!("voice: synthesis {id} asked of the speech service {}", by.id);

  let _ = store::syntheses::set_state(&context.db, id, SynthesisState::Speaking, None).await;
  let asked = std::time::Instant::now();
  let mut answering = reached
    .provider
    .speak(reached.call(), &reached.voice, text, Some(language.code()))
    .await
    .map_err(|why| reached.failed(why).error)?;
  let unwritten = |why: std::io::Error| format!("the speech service's sound could not be written: {why}");
  let growing = out.with_extension("wav");
  let mut sound = context.sounds.begin(id, &growing).await.map_err(unwritten)?;

  sound.pass();

  let mut samples = std::mem::take(&mut answering.first);
  let header = speech_services::endless_wav().map_err(|why| format!("no WAV was begun: {why}"))?;

  sound.write(&header).await.map_err(unwritten)?;
  sound.write(&samples).await.map_err(unwritten)?;

  let timings = SoundTimings {
    asked_ms: Some(asked.elapsed().as_millis() as i64),
    ..SoundTimings::default()
  };

  told_sounding(context, events, id, &timings).await;

  while let Some(bytes) = answering.next(&reached.clocks).await.map_err(|why| why.to_string())? {
    if samples.len() + bytes.len() > MOST_HELD_SOUND {
      return Err("the speech service's sound is too long".to_owned());
    }

    sound.write(&bytes).await.map_err(unwritten)?;
    samples.extend_from_slice(&bytes);
  }

  kept_whole(context, &samples, &mut sound, out, &unwritten).await?;

  Ok(Spoken {
    address: format!("the speech service {}", by.id),
    sound,
  })
}

// A line whose samples are all there: the followers of its growing WAV read to its end, and its OGG is made at `out`
// from the whole of it.
async fn kept_whole(
  context: &Context,
  samples: &[u8],
  sound: &mut Sounding,
  out: &std::path::Path,
  unwritten: &impl Fn(std::io::Error) -> String,
) -> Result<(), String> {
  sound.end();

  let whole = out.with_extension("whole.wav");
  // A stop drops this wherever it stands, so the files leave with the guard.
  let mut unkept = Unkept(vec![whole.clone(), out.to_path_buf()]);
  let written = speech_services::wav(samples).map_err(|why| format!("the sound was not written: {why}"))?;

  tokio::fs::write(&whole, written).await.map_err(unwritten)?;

  synth::encode(&whole, out, &context.settings).await?;
  unkept.0.pop();

  Ok(())
}

// A synthesis's first sound kept and told as `synthesis.sounding`, and its briefing's as `briefing.sounding`, in the one
// hold of the event log; a synthesis that ended meanwhile tells nothing.
async fn told_sounding(context: &Context, events: &Events, id: i64, timings: &SoundTimings) {
  let writing = events.write().await;
  let db = &context.db;

  match store::syntheses::set_sounding(db, id, crate::now_ms(), timings).await {
    Ok(true) => {}
    Ok(false) => return,
    Err(why) => return eprintln!("voice: synthesis {id}'s first sound was not written: {why}"),
  }

  match store::syntheses::get(db, id).await {
    Ok(Some(row)) => {
      if let Err(why) = writing.record(SYNTHESIS_SOUNDING, &row.synthesis()).await {
        eprintln!("voice: synthesis {id}'s first sound was not published: {why}");
      }
    }
    Ok(None) => return,
    Err(why) => return eprintln!("voice: synthesis {id} was not read back: {why}"),
  }

  let briefing = match store::briefings::of_synthesis(db, id).await {
    Ok(Some(briefing)) => store::briefings::get(db, briefing).await,
    Ok(None) => return,
    Err(why) => Err(why),
  };

  match briefing {
    Ok(Some(row)) => {
      if let Err(why) = writing.record(BRIEFING_SOUNDING, &row).await {
        eprintln!("voice: briefing {}'s first sound was not published: {why}", row.id);
      }
    }
    Ok(None) => {}
    Err(why) => eprintln!("voice: the briefing of synthesis {id} was not read back: {why}"),
  }
}

// A synthesis's end told as `synthesis.ended`, within the hold its end was written under.
async fn ended_synthesis(
  writing: &Writing<'_>,
  db: &sea_orm::DatabaseConnection,
  id: i64,
) -> Result<(), Refused> {
  let Some(row) = store::syntheses::get(db, id).await? else {
    return Ok(());
  };

  writing.record(SYNTHESIS_ENDED, &row.synthesis()).await?;

  Ok(())
}

pub(super) fn sound_path(context: &Context, id: i64) -> PathBuf {
  context.settings.voice_folder().join("syntheses").join(format!("{id}.ogg"))
}
