//! The hearing and speech services a person or the platform registers (`docs/boundary-api.md`, 「Speech services」):
//! what a provider's connection says of itself and does, the providers the voice connects to, and the HTTP clients
//! they are called through.

pub mod address;
mod cartesia;
mod deepgram;
mod elevenlabs;
mod exchange;
mod openai;

use std::fmt;
use std::sync::Arc;

use futures_util::future::BoxFuture;

use crate::context::Clocks;
use crate::speech::api::Answering;
use crate::wire::SpeechKind;

/// A form a service is registered by.
#[derive(Debug)]
pub struct Form {
  /// What a registration keeps of the form; no two forms share one.
  pub key: &'static str,
  pub name: &'static str,
  /// The kinds it serves, each with the model it recommends, none where the person writes it.
  pub offers: &'static [(SpeechKind, Option<&'static str>)],
  /// The provider's own address; none where the person writes it.
  pub address: Option<&'static str>,
  pub key_needed: bool,
}

impl Form {
  pub fn serves(&self, kind: SpeechKind) -> bool {
    self.offers.iter().any(|(offered, _)| *offered == kind)
  }
}

/// One call of a registered service.
pub struct Call<'a> {
  /// The client the registration's owner is called through.
  pub client: &'a reqwest::Client,
  pub address: &'a str,
  pub model: &'a str,
  pub key: Option<&'a str>,
  /// The service's clocks (`Clocks::of_services`): their answer span bounds the wait for the words heard or the first
  /// sound, and each wait of the sound after it.
  pub clocks: &'a Clocks,
}

/// The service refused the key.
pub const KEY_REFUSED: &str = "service-key-refused";
/// The service is past a limit of its own.
pub const OVER_LIMIT: &str = "service-over-limit";
/// The service refused the call any other way.
pub const REFUSED: &str = "service-refused";
/// The service did not answer in time.
pub const SLOW: &str = "service-slow";
/// The service was not reached, or its answer broke off.
pub const UNREACHABLE: &str = "service-unreachable";
/// The service answered with no words and no sound.
pub const BAD_ANSWER: &str = "service-bad-answer";

/// Why a provider gave nothing: the refusal's code and what was said, with neither the key nor the address in it.
#[derive(Debug)]
pub struct Failed {
  pub code: &'static str,
  pub said: String,
}

impl Failed {
  fn unserved(what: &str) -> Self {
    Self {
      code: REFUSED,
      said: format!("this provider {what}"),
    }
  }
}

/// The whole of a sound a provider began, at most `most` bytes of it.
pub async fn whole(call: &Call<'_>, answering: Answering, most: usize) -> Result<Vec<u8>, Failed> {
  exchange::whole(call, answering, most).await
}

/// A provider's connection. One that serves a single kind leaves the other call as it stands.
pub trait Provider: fmt::Debug + Send + Sync {
  fn forms(&self) -> &'static [Form];

  /// The words heard in a WAV.
  fn hear<'a>(
    &'a self,
    _call: Call<'a>,
    _sound: Vec<u8>,
    _language: Option<&'a str>,
  ) -> BoxFuture<'a, Result<String, Failed>> {
    Box::pin(async { Err(Failed::unserved("hears nothing")) })
  }

  /// Whether the words so far are asked of it while a part of a live talk is being said.
  fn hears_partials(&self) -> bool {
    false
  }

  /// A text said in `voice` as 24 kHz mono 16-bit samples, answered once its first sound is there; `language` is the
  /// text's where it is known.
  fn speak<'a>(
    &'a self,
    _call: Call<'a>,
    _voice: &'a str,
    _text: &'a str,
    _language: Option<&'a str>,
  ) -> BoxFuture<'a, Result<Answering, Failed>> {
    Box::pin(async { Err(Failed::unserved("speaks nothing")) })
  }
}

/// The providers the voice connects to.
fn members() -> Vec<Arc<dyn Provider>> {
  vec![
    Arc::new(openai::OPENAI),
    Arc::new(openai::GROQ),
    Arc::new(elevenlabs::ElevenLabs),
    Arc::new(deepgram::Deepgram),
    Arc::new(cartesia::Cartesia),
    Arc::new(openai::COMPATIBLE),
  ]
}

/// The providers, and the clients their calls go out through.
#[derive(Clone, Debug)]
pub struct Services {
  members: Arc<[Arc<dyn Provider>]>,
  clients: address::Clients,
}

impl Services {
  pub fn new(members: Vec<Arc<dyn Provider>>) -> Self {
    Self {
      members: members.into(),
      clients: address::Clients::default(),
    }
  }

  /// Every provider's forms, in the providers' order.
  pub fn forms(&self) -> impl Iterator<Item = &'static Form> {
    self.members.iter().flat_map(|provider| provider.forms())
  }

  /// The form `key` names and the provider it is of.
  pub fn form(&self, key: &str) -> Option<(&dyn Provider, &'static Form)> {
    self.members.iter().find_map(|provider| {
      provider
        .forms()
        .iter()
        .find(|form| form.key == key)
        .map(|form| (provider.as_ref(), form))
    })
  }

  /// The client a registration of `owner`'s is called through at `address`, which is checked again here.
  pub fn client(&self, owner: Option<i64>, address: &str) -> Result<&reqwest::Client, String> {
    self.clients.of(owner, address)
  }
}

impl Default for Services {
  fn default() -> Self {
    Self::new(members())
  }
}
