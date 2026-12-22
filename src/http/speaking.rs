//! A synthesis's speaking, run apart from the call that took it in, to its end.

use std::path::PathBuf;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::Refused;
use super::briefings::brief;
use super::syntheses::{Words, keep_record, record};
use crate::context::{Clocks, Context, Reads, Wait};
use crate::events::{BRIEFING_SOUNDING, Events, SYNTHESIS_ENDED, SYNTHESIS_SOUNDING, Writing};
use crate::speech::growing::Sounding;
use crate::speech::{api, node, synth};
use crate::store::syntheses::SpokenFrom;
use crate::store::{self, voices};
use crate::wire::{SoundTimings, SynthesisState};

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
    Some(_) => first_wait(&voice),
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

  let spoken = speak_by_api(context, &events, id, &voice, &text, &out).await;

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

      eprintln!("voice: synthesis {id} done by the speech API at {address}: {sound_ms} ms of sound");

      let _ = ended_synthesis(&writing, &context.db, id).await;

      sound.finish();
    }
    Ok(false) => {}
    Err(why) => eprintln!("voice: synthesis {id} was spoken but its state was not written: {why}"),
  }
}

// A line's sound kept at its place, its speech API's address, and the writer a reader of the growing file follows
// until it is finished.
struct Spoken {
  address: String,
  sound: Sounding,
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
  let speech = api::of(voice)?;

  context.waits.set(id, Wait::speech(&speech.address));
  eprintln!("voice: synthesis {id} asked of the speech API at {}", speech.address);

  let _ = store::syntheses::set_state(&context.db, id, SynthesisState::Speaking, None).await;
  let key = speech.key(&context.settings).map_err(|why| why.to_string())?;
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

  let mut timings: SoundTimings = answering
    .timing
    .as_deref()
    .and_then(|said| serde_json::from_str(said).ok())
    .unwrap_or_default();

  timings.asked_ms = Some(asked.elapsed().as_millis() as i64);
  told_sounding(context, events, id, &timings).await;

  while let Some(bytes) = answering.next(&context.clocks).await.map_err(|why| why.to_string())? {
    sound.write(&bytes).await.map_err(unwritten)?;
  }

  Ok(Spoken {
    address: speech.address,
    sound,
  })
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
