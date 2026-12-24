//! What every part of the voice stands on: its settings, its database, the units it calls, what each synthesis that
//! has not ended waits on, when the caller of a synthesis or a transcription last read it, the clocks that end them,
//! the turn transcriptions take, and the signal each line this process speaks is stopped by.

use std::collections::HashMap;
use std::fmt;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use sea_orm::DatabaseConnection;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::policy::POLICY;
use crate::settings::Settings;
use crate::store;
use crate::units::Units;
use crate::wire::{SynthesisWait, WaitOn};

/// The voice's settings, its store, its clients of the other units, what its syntheses wait on, when the callers of
/// its syntheses and transcriptions last read them, the clocks that end them, the transcriptions' turn, and the stop
/// signals of the lines it speaks.
#[derive(Clone, Debug)]
pub struct Context {
  pub settings: Settings,
  pub db: DatabaseConnection,
  pub units: Units,
  pub waits: Waits,
  pub reads: Reads,
  /// The transcriptions' own reads: their ids are numbered apart from the syntheses'.
  pub transcription_reads: Reads,
  /// The one transcription heard at a time, taken in the order waited for.
  pub transcribing: Arc<tokio::sync::Mutex<()>>,
  pub clocks: Clocks,
  pub stops: Stops,
  pub cards: crate::speech::card::Shared,
  pub sounds: crate::speech::growing::Growing,
  pub turns: crate::speech::turn::Turns,
  pub ears: crate::speech::live_models::LiveEars,
  pub trackers: crate::speech::tracker::Trackers,
  pub speakers: crate::speech::speaker::Speakers,
  pub services: crate::speech::services::Services,
}

/// What a synthesis waits on as its speaking tells it: its kind and an English sentence saying it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wait {
  pub on: WaitOn,
  pub said: String,
}

impl Wait {
  /// A wait on the line's words being converted.
  pub fn words(said: &str) -> Self {
    Self {
      on: WaitOn::Words,
      said: said.to_owned(),
    }
  }

  /// A wait on the speech API at `address`, asked for the line.
  pub fn speech(address: &str) -> Self {
    Self {
      on: WaitOn::Speech,
      said: format!("asked of the speech API at {address}"),
    }
  }

  /// Where a synthesis stood while it waited so, as the journal line of its end names it.
  pub fn stood(&self) -> String {
    match self.on {
      WaitOn::Words => "waiting on its spoken words",
      WaitOn::Demand => "waiting for its card",
      WaitOn::Node => "waiting on its node",
      WaitOn::Speech => "waiting on its speech API",
    }
    .to_owned()
  }
}

/// What each synthesis of this process that has not ended waits on, by its id, and since when: held in memory alone,
/// since only the process that waits knows it.
#[derive(Clone, Debug, Default)]
pub struct Waits(Arc<Mutex<HashMap<i64, (Wait, i64)>>>);

impl Waits {
  /// What the synthesis waits on now; its moment kept where the wait is the one it held, and now otherwise.
  pub fn set(&self, synthesis: i64, wait: Wait) {
    let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
    let since = match held.get(&synthesis) {
      Some((was, since)) if *was == wait => *since,
      _ => crate::now_ms(),
    };

    held.insert(synthesis, (wait, since));
  }

  /// The synthesis waits on nothing any more.
  pub fn clear(&self, synthesis: i64) {
    self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&synthesis);
  }

  /// Where the synthesis stands while it waits (`Wait::stood`); none once it waits on nothing.
  pub fn stood(&self, synthesis: i64) -> Option<String> {
    let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);

    held.get(&synthesis).map(|(wait, _)| wait.stood())
  }

  /// What the synthesis waits on as the wire answers it, and the sentence saying it, where it waits.
  pub fn of(&self, synthesis: i64) -> Option<(SynthesisWait, String)> {
    let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
    let (wait, since) = held.get(&synthesis)?;

    Some((
      SynthesisWait {
        on: wait.on,
        node: None,
        demand_id: None,
        since: *since,
      },
      wait.said.clone(),
    ))
  }
}

/// When the caller of each synthesis, or of each transcription, last read it, by its id, for the caller's clock: held
/// in memory alone, since a process that takes a synthesis up starts its caller's clock again.
#[derive(Clone, Debug, Default)]
pub struct Reads(Arc<Mutex<HashMap<i64, Instant>>>);

impl Reads {
  /// The work read by its caller at `at`, as the clocks count it.
  pub fn read(&self, id: i64, at: Instant) {
    self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(id, at);
  }

  /// When its caller last read it, where it was read.
  pub fn last(&self, id: i64) -> Option<Instant> {
    self.0.lock().unwrap_or_else(PoisonError::into_inner).get(&id).copied()
  }

  /// The work ended: its reads are forgotten.
  pub fn forget(&self, id: i64) {
    self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
  }
}

/// The time the clocks that end a synthesis are counted on: the runtime's own, or one a test moves by hand, so a
/// test of a clock never waits on the real one.
pub trait Clock: fmt::Debug + Send + Sync {
  /// This moment.
  fn now(&self) -> Instant;

  /// Ends once this clock reaches `due`.
  fn sleep_until(&self, due: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

/// The runtime's own clock, the one the service runs on.
#[derive(Clone, Copy, Debug, Default)]
pub struct RuntimeClock;

impl Clock for RuntimeClock {
  fn now(&self) -> Instant {
    Instant::now()
  }

  fn sleep_until(&self, due: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(tokio::time::sleep_until(due))
  }
}

/// The clocks that end a synthesis or a transcription (`docs/boundary-api.md`, 「The clocks」): their spans, the policy's or shorter
/// where a test sets them, and the clock they are counted on.
#[derive(Clone, Debug)]
pub struct Clocks {
  /// How long a synthesis or a transcription its caller has not read waits before it fails.
  pub caller_gone: Duration,
  /// How long a transcription may take from its turn coming.
  pub transcription: Duration,
  /// How long the node service may take to say how a voice node is reached, and one command on the node may take.
  pub node_answer: Duration,
  /// How long a speech API may take to answer a line.
  pub speech_answer: Duration,
  /// How long a speech API may take to begin a part of a line with alerts.
  pub part_answer: Duration,
  /// How long a registered speech service may take to answer a call.
  pub service_answer: Duration,
  /// How a line whose voice name table does not answer is asked again, and how many tries fail before the line does.
  pub names: Retries,
  /// The clock every span is counted on.
  pub clock: Arc<dyn Clock>,
}

/// How the tries of one wait are paced (`docs/boundary-api.md`, 「The clocks」): the wait after the first try that
/// failed, doubled after each one after it up to the longest, and how many tries fail before the line does.
#[derive(Clone, Copy, Debug)]
pub struct Retries {
  /// The wait after the first try that failed.
  pub first_wait: Duration,
  /// The longest wait between two tries.
  pub longest_wait: Duration,
  /// How many tries fail before the line does.
  pub tries: u32,
}

impl Retries {
  /// The wait after the `failed`th try that failed, counted from one.
  pub fn wait_after(&self, failed: u32) -> Duration {
    let doubled = self.first_wait.saturating_mul(2_u32.saturating_pow(failed.saturating_sub(1)));

    doubled.min(self.longest_wait)
  }
}

impl Clocks {
  /// These clocks as a registered service's call stands on them: the speech answer's span is the service's.
  pub fn of_services(&self) -> Self {
    Self {
      speech_answer: self.service_answer,
      ..self.clone()
    }
  }

  /// These clocks as a part of a line with alerts begins on them: the speech answer's span is the part's.
  pub fn of_parts(&self) -> Self {
    Self {
      speech_answer: self.part_answer,
      ..self.clone()
    }
  }

  /// This moment, as the spans are counted.
  pub fn now(&self) -> Instant {
    self.clock.now()
  }

  /// Ends once the clock reaches `due`.
  pub async fn until(&self, due: Instant) {
    self.clock.sleep_until(due).await;
  }

  /// What `work` comes to, or nothing where the clock runs `span` first, counted from the first poll.
  pub async fn within<T>(&self, span: Duration, work: impl Future<Output = T>) -> Option<T> {
    let due = self.now() + span;

    tokio::select! {
      done = work => Some(done),
      () = self.until(due) => None,
    }
  }
}

impl Default for Clocks {
  fn default() -> Self {
    let spans = POLICY.clocks;

    Self {
      caller_gone: Duration::from_secs(spans.caller_gone_seconds),
      transcription: Duration::from_secs(spans.transcription_seconds),
      node_answer: Duration::from_secs(spans.node_answer_seconds),
      speech_answer: Duration::from_secs(spans.speech_answer_seconds),
      part_answer: Duration::from_secs(spans.part_answer_seconds),
      service_answer: Duration::from_secs(spans.service_answer_seconds),
      names: Retries {
        first_wait: Duration::from_secs(spans.names_first_wait_seconds),
        longest_wait: Duration::from_secs(spans.names_longest_wait_seconds),
        tries: spans.names_tries,
      },
      clock: Arc::new(RuntimeClock),
    }
  }
}

/// The signal each line of this process is stopped by, by its synthesis's id: held in memory alone, since only the
/// process that speaks a line can end its speaking. A line's signal stands from before its speaking starts until it
/// ends, so a stop that comes before the speaking is first polled is heard all the same.
#[derive(Clone, Debug, Default)]
pub struct Stops(Arc<Mutex<HashMap<i64, CancellationToken>>>);

impl Stops {
  /// The signal a line about to be spoken listens on.
  pub fn watch(&self, synthesis: i64) -> CancellationToken {
    let signal = CancellationToken::new();

    self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(synthesis, signal.clone());

    signal
  }

  /// The line's signal let go as its speaking ends.
  pub fn forget(&self, synthesis: i64) {
    self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&synthesis);
  }

  /// The line told to stop, where this process speaks it.
  pub fn stop(&self, synthesis: i64) {
    if let Some(signal) = self.0.lock().unwrap_or_else(PoisonError::into_inner).get(&synthesis) {
      signal.cancel();
    }
  }
}

impl Context {
  /// The context the settings where they stand name, its store migrated to the newest.
  pub async fn open(connections: u32) -> Result<Self, String> {
    let settings = Settings::load().map_err(|why| why.to_string())?;
    let db = store::connect(&settings.database, connections).await.map_err(|why| why.to_string())?;

    store::migrate(&db).await.map_err(|why| why.to_string())?;
    store::voices::seed_names(&db, &store::voices::seeds(), crate::now_ms() / 1000)
      .await
      .map_err(|why| why.to_string())?;

    let units = Units::new(&settings).map_err(|why| why.to_string())?;

    Ok(Self {
      settings,
      db,
      units,
      waits: Waits::default(),
      reads: Reads::default(),
      transcription_reads: Reads::default(),
      transcribing: Default::default(),
      clocks: Clocks::default(),
      stops: Stops::default(),
      cards: crate::speech::card::Shared::default(),
      sounds: Default::default(),
      turns: Default::default(),
      ears: Default::default(),
      trackers: Default::default(),
      speakers: Default::default(),
      services: Default::default(),
    })
  }
}
