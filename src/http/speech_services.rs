//! The speech service routes (`docs/boundary-api.md`, 「Speech services」): a person registers their own, a call that
//! names no person registers the platform's, and a platform one is used by everyone or by those the account service
//! holds as its `member`s. The account removal's two routes take a person's own with them.

use std::collections::BTreeSet;
use std::io::Cursor;
use std::time::Instant;

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::syntheses::within_bounds;
use super::{MOST_SOUND, Refused, Served, body_of, live_speech, query_of};
use crate::callers;
use crate::context::Clocks;
use crate::script::reading::Language;
use crate::speech::services::{self, Call, Failed, KEY_REFUSED, Provider, address};
use crate::store::speech_services::{self, Registration, Row};
use crate::units::UnitError;
use crate::wire::{
  AccountCounts, AccountHeld, AccountRemoved, NewSpeechService, Page, SpeechKind, SpeechOffer,
  SpeechProvider, SpeechService, SpeechServiceChange, SpeechServiceQuery, SpeechServiceTest,
  SpeechServiceTested,
};

/// The kind of object the account service keeps a platform service's members on.
const OBJECT_KIND: &str = "voice/speech-service";

/// The rate of the samples a provider says a line in.
const SPOKEN_RATE: u32 = 24_000;

/// The most characters a label, and a model or a voice, hold.
const MOST_LABEL: usize = 64;
const MOST_NAME: usize = 128;

fn object(id: i64) -> String {
  format!("{OBJECT_KIND}:{id}")
}

fn gone(id: impl std::fmt::Display) -> Refused {
  Refused::new(StatusCode::NOT_FOUND, "service-gone", format!("there is no speech service {id}"))
}

fn unchecked(why: UnitError) -> Refused {
  Refused::new(StatusCode::BAD_GATEWAY, "access-unchecked", why.to_string())
}

// The name a registration's key is kept under.
fn key_name(id: i64) -> String {
  format!("voice-service-{id}.key")
}

// The key kept among the secrets of whoever registered the service; none where no file there holds one.
fn kept_key(served: &Served, row: &Row) -> Option<String> {
  let name = key_name(row.id);
  let file = match row.owner {
    Some(owner) => format!("users/{owner}/{name}"),
    None => name,
  };

  served.context.settings.token(&file).ok().flatten()
}

// A registration as `person` is answered it, `people` being a platform one's members.
fn shown(served: &Served, row: Row, person: Option<i64>, people: Option<Vec<String>>) -> SpeechService {
  let mine = person.is_some() && row.owner == person;
  // The platform caller and the owner manage it; anyone else only picks it.
  let managed = row.owner == person;
  let key_held = kept_key(served, &row).is_some();
  let Row { id, service, owner } = row;

  SpeechService {
    id,
    kind: service.kind,
    provider: service.provider,
    label: service.label,
    model: service.model,
    address: managed.then_some(service.address),
    voice: service.voice.filter(|_| managed),
    everyone: (managed && owner.is_none()).then_some(service.everyone),
    people: people.filter(|_| managed && owner.is_none()),
    mine,
    key_name: key_name(id),
    key_held,
  }
}

/// A service as it is called: its provider, and what the call goes out with.
pub(super) struct Reached<'a> {
  pub(super) provider: &'a dyn Provider,
  pub(super) form: &'static str,
  /// The voice a speech service speaks in.
  pub(super) voice: String,
  pub(super) clocks: Clocks,
  client: &'a reqwest::Client,
  label: String,
  address: String,
  model: String,
  key: Option<String>,
}

impl Reached<'_> {
  pub(super) fn call(&self) -> Call<'_> {
    Call {
      client: self.client,
      address: &self.address,
      model: &self.model,
      key: self.key.as_deref(),
      clocks: &self.clocks,
    }
  }

  pub(super) fn failed(&self, why: Failed) -> Refused {
    failed(&self.label, why)
  }
}

fn failed(label: &str, why: Failed) -> Refused {
  Refused::new(StatusCode::BAD_GATEWAY, why.code, format!("{label}: {}", why.said))
}

// The service of `owner`'s that `service` describes, ready to be called with `key`.
fn reached<'a>(
  served: &'a Served,
  owner: Option<i64>,
  service: Registration,
  key: Option<String>,
) -> Result<Reached<'a>, Refused> {
  let refused = |code, said: String| failed(&service.label, Failed { code, said });
  let services = &served.context.services;
  let Some((provider, form)) = services.form(&service.provider) else {
    return Err(refused(services::REFUSED, format!("there is no provider {}", service.provider)));
  };

  if form.key_needed && key.is_none() {
    return Err(refused(KEY_REFUSED, "no key is kept for it".to_owned()));
  }

  let client = services
    .client(owner, &service.address)
    .map_err(|why| refused(services::REFUSED, why))?;

  Ok(Reached {
    provider,
    form: form.key,
    voice: service.voice.unwrap_or_default(),
    clocks: served.context.clocks.of_services(),
    client,
    label: service.label,
    address: service.address,
    model: service.model,
    key,
  })
}

/// The registration `id` as `person` may use it for a talk's hearing or speech, ready to be called: a person's own
/// is theirs alone, and the platform's everyone's or its members'.
pub(super) async fn used<'a>(
  served: &'a Served,
  person: Option<i64>,
  id: i64,
  kind: SpeechKind,
) -> Result<Reached<'a>, Refused> {
  let row = speech_services::get(&served.context.db, id).await?.ok_or_else(|| gone(id))?;
  let allowed = match (row.owner, person) {
    (Some(owner), person) => person == Some(owner),
    (None, _) if row.service.everyone => true,
    (None, None) => false,
    (None, Some(person)) => {
      let web = &served.context.units.web;
      let held = web.member_of(&format!("user:{person}"), OBJECT_KIND).await.map_err(unchecked)?;

      held.every || held.objects.contains(&object(id))
    }
  };

  if !allowed {
    return Err(Refused::new(
      StatusCode::CONFLICT,
      "service-not-allowed",
      format!("the speech service {id} is not the caller's to use"),
    ));
  }

  if row.service.kind != kind {
    return Err(Refused::bad_request(format!("the speech service {id} serves no {}", kind.as_str())));
  }

  let key = kept_key(served, &row);

  reached(served, row.owner, row.service, key)
}

// The members of a platform service that not everyone may use.
async fn members(served: &Served, row: &Row) -> Result<Vec<String>, Refused> {
  if row.service.everyone {
    return Ok(Vec::new());
  }

  served.context.units.web.members(&object(row.id)).await.map_err(unchecked)
}

/// `GET /speech-providers`.
pub(super) async fn providers(State(served): State<Served>) -> Json<Page<SpeechProvider>> {
  let items = served
    .context
    .services
    .forms()
    .map(|form| SpeechProvider {
      key: form.key.to_owned(),
      name: form.name.to_owned(),
      offers: form
        .offers
        .iter()
        .map(|(kind, model)| SpeechOffer {
          kind: *kind,
          model: model.map(str::to_owned),
        })
        .collect(),
      address: form.address.map(str::to_owned),
      key_needed: form.key_needed,
    })
    .collect();

  Json(Page { items, more: false })
}

/// `GET /speech-services`: a person's own and the platform's they may use, or every platform one where the call names
/// no person.
pub(super) async fn list(
  State(served): State<Served>,
  headers: HeaderMap,
  read: Result<axum::extract::Query<SpeechServiceQuery>, QueryRejection>,
) -> Result<Json<Page<SpeechService>>, Refused> {
  let person = callers::owner(&headers)?;
  let SpeechServiceQuery { kind } = query_of(read)?;
  let mut rows = speech_services::list(&served.context.db, person, kind).await?;
  let mut items = Vec::with_capacity(rows.len());

  if let Some(person) = person {
    let restricted = |row: &Row| row.owner.is_none() && !row.service.everyone;

    if rows.iter().any(restricted) {
      let web = &served.context.units.web;
      let held = web.member_of(&format!("user:{person}"), OBJECT_KIND).await.map_err(unchecked)?;

      rows.retain(|row| !restricted(row) || held.every || held.objects.contains(&object(row.id)));
    }
  }

  for row in rows {
    let people = match person {
      None => Some(members(&served, &row).await?),
      Some(_) => None,
    };

    items.push(shown(&served, row, person, people));
  }

  Ok(Json(Page { items, more: false }))
}

// A name trimmed, refused where it is empty or longer than `most`.
fn named(value: &str, what: &str, most: usize) -> Result<String, Refused> {
  let value = value.trim();

  if !(1..=most).contains(&value.chars().count()) {
    return Err(Refused::bad_request(format!("{what} is 1 to {most} characters")));
  }

  Ok(value.to_owned())
}

// A registration as it would be kept, or why it cannot be.
fn checked(served: &Served, owner: Option<i64>, asked: Registration) -> Result<Registration, Refused> {
  let Some((_, form)) = served.context.services.form(&asked.provider) else {
    return Err(Refused::bad_request(format!("there is no provider {}", asked.provider)));
  };

  if !form.serves(asked.kind) {
    return Err(Refused::bad_request(format!("{} serves no {}", form.name, asked.kind.as_str())));
  }

  let voice = match (asked.kind, asked.voice) {
    (SpeechKind::Speech, Some(voice)) => Some(named(&voice, "a voice", MOST_NAME)?),
    (SpeechKind::Speech, None) => return Err(Refused::bad_request("a speech service names its voice")),
    (SpeechKind::Hearing, None) => None,
    (SpeechKind::Hearing, Some(_)) => {
      return Err(Refused::bad_request("a hearing service has no voice"));
    }
  };
  let address = asked.address.trim().trim_end_matches('/').to_owned();

  address::checked(owner, &address).map_err(Refused::bad_request)?;

  Ok(Registration {
    label: named(&asked.label, "a label", MOST_LABEL)?,
    model: named(&asked.model, "a model", MOST_NAME)?,
    address,
    voice,
    ..asked
  })
}

// The members asked for, each `user:<id>` or `unit:<id>`.
fn subjects(people: Vec<String>) -> Result<BTreeSet<String>, Refused> {
  let numbered = |person: &String| {
    person.split_once(':').is_some_and(|(kind, id)| {
      matches!(kind, "user" | "unit")
        && id.parse::<i32>().is_ok_and(|number| number > 0 && number.to_string() == id)
    })
  };

  if let Some(wrong) = people.iter().find(|person| !numbered(person)) {
    return Err(Refused::bad_request(format!("`{wrong}` is no `user:<id>` or `unit:<id>`")));
  }

  Ok(people.into_iter().collect())
}

// Who may use a registration is the platform's to say, and names nobody where everyone may.
fn access(
  owner: Option<i64>,
  everyone: bool,
  asked: bool,
  people: Option<&[String]>,
) -> Result<(), Refused> {
  if owner.is_some() && asked {
    return Err(Refused::bad_request("a person's own service is used by them alone"));
  }

  if everyone && people.is_some_and(|people| !people.is_empty()) {
    return Err(Refused::bad_request("a service everyone uses names no people"));
  }

  Ok(())
}

// The members of a registration made to be exactly `wanted`.
async fn keep_members(served: &Served, id: i64, wanted: &BTreeSet<String>) -> Result<(), Refused> {
  let web = &served.context.units.web;
  let object = object(id);
  let held: BTreeSet<String> = web.members(&object).await.map_err(unchecked)?.into_iter().collect();

  for subject in held.difference(wanted) {
    web.remove_member(subject, &object).await.map_err(unchecked)?;
  }

  for subject in wanted.difference(&held) {
    web.add_member(subject, &object).await.map_err(|why| match why {
      // The account service holds no such person or unit.
      UnitError::Refused {
        status: 404, error, ..
      } => Refused::bad_request(error),
      why => unchecked(why),
    })?;
  }

  Ok(())
}

/// `POST /speech-services`.
pub(super) async fn add(
  State(served): State<Served>,
  headers: HeaderMap,
  read: Result<Json<NewSpeechService>, JsonRejection>,
) -> Result<(StatusCode, Json<SpeechService>), Refused> {
  let owner = callers::owner(&headers)?;
  let asked = body_of(read)?;
  let everyone = asked.everyone.unwrap_or(false);

  access(
    owner,
    everyone,
    asked.everyone.is_some() || asked.people.is_some(),
    asked.people.as_deref(),
  )?;

  let people = subjects(asked.people.unwrap_or_default())?;
  let service = checked(
    &served,
    owner,
    Registration {
      kind: asked.kind,
      provider: asked.provider,
      label: asked.label,
      address: asked.address,
      model: asked.model,
      voice: asked.voice,
      everyone,
    },
  )?;
  let row = speech_services::add(&served.context.db, &service, owner, crate::now_ms()).await?;

  if !people.is_empty()
    && let Err(refused) = keep_members(&served, row.id, &people).await
  {
    // A registration whose members were not all written is not kept.
    if let Err(why) = keep_members(&served, row.id, &BTreeSet::new()).await {
      eprintln!("voice-server: the members of speech service {} were left: {}", row.id, why.error);
    }

    speech_services::remove(&served.context.db, row.id).await?;

    return Err(refused);
  }

  let people = owner.is_none().then(|| people.into_iter().collect());

  Ok((StatusCode::CREATED, Json(shown(&served, row, owner, people))))
}

/// `POST /speech-services/tests`: a registration, or one about to be, tried once. A kept key is tried by whoever
/// registered it alone.
pub(super) async fn test(
  State(served): State<Served>,
  headers: HeaderMap,
  read: Result<Json<SpeechServiceTest>, JsonRejection>,
) -> Result<Json<SpeechServiceTested>, Refused> {
  let owner = callers::owner(&headers)?;
  let asked = body_of(read)?;
  let row = match asked.id {
    Some(id) => Some(
      speech_services::get(&served.context.db, id)
        .await?
        .filter(|row| row.owner == owner)
        .ok_or_else(|| gone(id))?,
    ),
    None => None,
  };
  let typed = asked.key.map(|key| key.trim().to_owned()).filter(|key| !key.is_empty());
  let key = typed.or_else(|| row.as_ref().and_then(|row| kept_key(&served, row)));
  let held = row.map(|row| row.service);
  let kind = match (asked.kind, &held) {
    (Some(kind), Some(held)) if kind != held.kind => {
      return Err(Refused::bad_request("a registration keeps its kind"));
    }
    (kind, held) => kind.or(held.as_ref().map(|held| held.kind)),
  };
  let (label, provider, address, model, voice) = match held {
    Some(held) => (Some(held.label), Some(held.provider), Some(held.address), Some(held.model), held.voice),
    None => (None, None, None, None, None),
  };
  let needed = |value: Option<String>, what: &str| {
    value.ok_or_else(|| Refused::bad_request(format!("a test names its {what}")))
  };
  let provider = needed(asked.provider.or(provider), "provider")?;
  let label = label.unwrap_or_else(|| {
    served
      .context
      .services
      .form(&provider)
      .map_or_else(|| provider.clone(), |(_, form)| form.name.to_owned())
  });
  let service = checked(
    &served,
    owner,
    Registration {
      kind: kind.ok_or_else(|| Refused::bad_request("a test names its kind"))?,
      provider,
      label,
      address: needed(asked.address.or(address), "address")?,
      model: needed(asked.model.or(model), "model")?,
      voice: asked.voice.or(voice),
      everyone: false,
    },
  )?;
  let language = asked.language;

  if let Some(language) = &language {
    live_speech::language_code(language)?;
  }

  match service.kind {
    SpeechKind::Hearing => {
      let sound = STANDARD
        .decode(needed(asked.sound, "sound")?)
        .map_err(|why| Refused::bad_request(format!("the sound is not base64: {why}")))?;

      live_speech::wav_seconds(&sound)?;

      let reached = reached(&served, owner, service, key)?;
      let called = Instant::now();
      let text = reached
        .provider
        .hear(reached.call(), sound, language.as_deref())
        .await
        .map_err(|why| reached.failed(why))?;

      Ok(Json(SpeechServiceTested {
        ms: called.elapsed().as_millis() as u64,
        text: Some(text.trim().to_owned()),
        sound: None,
      }))
    }
    SpeechKind::Speech => {
      let text = needed(asked.text, "text")?;

      within_bounds(&text, None)?;

      if text.trim().is_empty() {
        return Err(Refused::bad_request("a test says a text; this one has nothing to say"));
      }

      let language = language.or_else(|| Language::of_line(&text).map(|said| said.code().to_owned()));
      let reached = reached(&served, owner, service, key)?;
      let called = Instant::now();
      let answering = reached
        .provider
        .speak(reached.call(), &reached.voice, &text, language.as_deref())
        .await
        .map_err(|why| reached.failed(why))?;
      let ms = called.elapsed().as_millis() as u64;
      let samples = services::whole(&reached.call(), answering, MOST_SOUND)
        .await
        .map_err(|why| reached.failed(why))?;
      let sound =
        wav(&samples).map_err(|why| Refused::failed(format!("the sound was not written: {why}")))?;

      Ok(Json(SpeechServiceTested {
        ms,
        text: None,
        sound: Some(STANDARD.encode(sound)),
      }))
    }
  }
}

/// The head of a WAV of bare samples whose length is not yet known: its two sizes are the largest there are.
pub(super) fn endless_wav() -> Result<Vec<u8>, hound::Error> {
  let mut head = wav(&[])?;
  let data = head.len() - 4;

  head[4..8].fill(0xff);
  head[data..].fill(0xff);

  Ok(head)
}

/// Bare 16-bit mono samples as a WAV.
pub(super) fn wav(samples: &[u8]) -> Result<Vec<u8>, hound::Error> {
  let spec = hound::WavSpec {
    channels: 1,
    sample_rate: SPOKEN_RATE,
    bits_per_sample: 16,
    sample_format: hound::SampleFormat::Int,
  };
  let mut file = Cursor::new(Vec::new());
  let mut writer = hound::WavWriter::new(&mut file, spec)?;

  for sample in samples.as_chunks::<2>().0 {
    writer.write_sample(i16::from_le_bytes(*sample))?;
  }

  writer.finalize()?;

  Ok(file.into_inner())
}

// The registration the path names, where it is the caller's to change: a person's own, or the platform's for a call
// that names no person.
async fn managed(
  served: &Served,
  headers: &HeaderMap,
  read: Result<Path<i64>, PathRejection>,
) -> Result<Row, Refused> {
  let owner = callers::owner(headers)?;
  let Path(id) = read.map_err(|why| Refused::bad_request(format!("the path names no service: {why}")))?;

  speech_services::get(&served.context.db, id)
    .await?
    .filter(|row| row.owner == owner)
    .ok_or_else(|| gone(id))
}

/// `PATCH /speech-services/{serviceId}`.
pub(super) async fn change(
  State(served): State<Served>,
  headers: HeaderMap,
  id: Result<Path<i64>, PathRejection>,
  read: Result<Json<SpeechServiceChange>, JsonRejection>,
) -> Result<Json<SpeechService>, Refused> {
  let row = managed(&served, &headers, id).await?;
  let asked = body_of(read)?;
  let held = row.service;
  let everyone = asked.everyone.unwrap_or(held.everyone);
  let touches_access = asked.everyone.is_some() || asked.people.is_some();

  access(row.owner, everyone, touches_access, asked.people.as_deref())?;

  let people = asked.people.map(subjects).transpose()?;
  let service = checked(
    &served,
    row.owner,
    Registration {
      kind: held.kind,
      provider: asked.provider.unwrap_or(held.provider),
      label: asked.label.unwrap_or(held.label),
      address: asked.address.unwrap_or(held.address),
      model: asked.model.unwrap_or(held.model),
      voice: asked.voice.or(held.voice),
      everyone,
    },
  )?;

  // Written before the row, so a failure leaves the row as it was and the change can be asked again.
  if touches_access {
    if everyone {
      keep_members(&served, row.id, &BTreeSet::new()).await?;
    } else if let Some(people) = &people {
      keep_members(&served, row.id, people).await?;
    } else if held.everyone {
      keep_members(&served, row.id, &BTreeSet::new()).await?;
    }
  }

  let changed = speech_services::change(&served.context.db, row.id, &service, crate::now_ms())
    .await?
    .ok_or_else(|| gone(row.id))?;
  let people = match changed.owner {
    None => Some(members(&served, &changed).await?),
    Some(_) => None,
  };
  let owner = changed.owner;

  Ok(Json(shown(&served, changed, owner, people)))
}

/// `DELETE /speech-services/{serviceId}`.
pub(super) async fn remove(
  State(served): State<Served>,
  headers: HeaderMap,
  id: Result<Path<i64>, PathRejection>,
) -> Result<StatusCode, Refused> {
  let row = managed(&served, &headers, id).await?;

  // The members go first, so a failure leaves the registration to be deleted again.
  if row.owner.is_none() {
    keep_members(&served, row.id, &BTreeSet::new()).await?;
  }

  speech_services::remove(&served.context.db, row.id).await?;

  Ok(StatusCode::NO_CONTENT)
}

fn account_of(read: Result<Path<i64>, PathRejection>) -> Result<i64, Refused> {
  read
    .map(|Path(account)| account)
    .map_err(|why| Refused::bad_request(format!("the path names no account: {why}")))
}

/// `GET /accounts/{account}/removal`.
pub(super) async fn account_holds(
  State(served): State<Served>,
  account: Result<Path<i64>, PathRejection>,
) -> Result<Json<AccountCounts>, Refused> {
  let speech_services = speech_services::count_owned(&served.context.db, account_of(account)?).await?;

  Ok(Json(AccountCounts {
    counts: AccountHeld { speech_services },
  }))
}

/// `DELETE /accounts/{account}`: the account's own registrations; its keys go with its secrets.
pub(super) async fn remove_account(
  State(served): State<Served>,
  account: Result<Path<i64>, PathRejection>,
) -> Result<Json<AccountRemoved>, Refused> {
  let speech_services = speech_services::remove_owned(&served.context.db, account_of(account)?).await?;

  Ok(Json(AccountRemoved {
    removed: AccountHeld { speech_services },
  }))
}

/// `GET /org-units/{unit}/removal`: the voice keeps nothing of an organisation unit's.
pub(super) async fn unit_holds() -> Json<serde_json::Value> {
  Json(serde_json::json!({ "counts": {} }))
}

/// `DELETE /org-units/{unit}`: nothing of an organisation unit's to remove.
pub(super) async fn remove_unit() -> Json<serde_json::Value> {
  Json(serde_json::json!({ "removed": {} }))
}
