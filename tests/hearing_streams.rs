//! The socket a live talk is heard over (`docs/boundary-api.md`, 「Spoken talk」): the words so far while a part is
//! said, the parts told in order and touching each other, a pause ended by what it sounds like or by its length, and
//! who may open one.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use bmo_voice::http::router;
use bmo_voice::speech::turn::{Judge, Turns};
use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use super::briefings::TOKEN;
use super::demands::{self, Answer};
use super::scratch::Scratch;
use super::speech_api::{Server, served_on_nodes, speech_server, until};
use super::speech_services::engine;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const STREAM: &str = "/hearing-streams?language=ko&talk=7-1&silenceMs=300&patienceMs=1200";

/// Judges every pause `probability`, once `open` lets it.
#[derive(Debug)]
struct Stub {
  probability: f32,
  open: Semaphore,
  asked: Mutex<u32>,
}

impl Judge for Stub {
  fn judge(&self, _file: PathBuf, _samples: Vec<f32>) -> BoxFuture<'_, Result<f32, String>> {
    Box::pin(async move {
      *self.asked.lock().unwrap() += 1;
      drop(self.open.acquire().await.expect("the judge stands"));

      Ok(self.probability)
    })
  }
}

fn stub(probability: f32, open: bool) -> Arc<Stub> {
  Arc::new(Stub {
    probability,
    open: Semaphore::new(usize::from(open)),
    asked: Mutex::new(0),
  })
}

async fn serve(router: Router) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  at
}

async fn open(at: SocketAddr, path: &str, token: &str, person: Option<&str>) -> Result<Socket, u16> {
  let mut request = format!("ws://{at}{path}").into_client_request().expect("a request");
  let headers = request.headers_mut();

  headers.insert("authorization", format!("Bearer {token}").parse().expect("a header"));

  if let Some(person) = person {
    headers.insert("owner-key", person.parse().expect("a header"));
  }

  match connect_async(request).await {
    Ok((socket, _)) => Ok(socket),
    Err(Error::Http(answer)) => Err(answer.status().as_u16()),
    Err(why) => panic!("{why}"),
  }
}

/// `ms` of sound, sent whole.
async fn sound(socket: &mut Socket, ms: usize) {
  socket.send(Message::binary(vec![0_u8; ms * 32])).await.expect("the sound goes");
}

async fn tell(socket: &mut Socket, kind: &str) {
  socket.send(Message::text(json!({ "type": kind }).to_string())).await.expect("it goes");
}

/// The next event of the kind `kind`, those of other kinds passed over.
async fn next(socket: &mut Socket, kind: &str) -> Value {
  let read = async {
    loop {
      let message = socket.next().await.expect("the socket stands").expect("a message");

      if let Message::Text(said) = message {
        let event: Value = serde_json::from_str(&said).expect("an event");

        if event["type"] == kind {
          return event;
        }
      }
    }
  };

  tokio::time::timeout(Duration::from_secs(20), read)
    .await
    .unwrap_or_else(|_| panic!("no {kind} came"))
}

// The samples of each WAV the speech server was handed, and its query.
fn heard(server: &Server) -> Vec<(usize, String)> {
  server
    .heard
    .lock()
    .unwrap()
    .iter()
    .map(|(_, query, sound)| ((sound.len() - 44) / 2, query.clone()))
    .collect()
}

#[tokio::test]
async fn the_words_come_while_a_part_is_said_and_a_part_judged_finished_ends_at_its_pause() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (mut served, _node) = served_on_nodes(&scratch, at, Some(master), &[]).await;

  Arc::get_mut(&mut served.context).expect("nothing else holds it yet").turns = Turns(stub(0.95, true));

  let engine = serve(router(served)).await;
  let mut socket = open(engine, STREAM, TOKEN, None).await.expect("the socket opens");

  // The first two hearings of a part hear it afresh, the next goes on from its words.
  for _ in 0..3 {
    sound(&mut socket, 500).await;
    assert_eq!(next(&mut socket, "partial").await["text"], "heard");
  }

  let asked = heard(&server);

  assert_eq!(asked.len(), 3, "{asked:?}");
  assert!(!asked[0].1.contains("prefix") && !asked[1].1.contains("prefix"), "{asked:?}");
  assert!(asked[2].1.contains("prefix=heard"), "{asked:?}");

  tell(&mut socket, "pause").await;

  let part = next(&mut socket, "part").await;

  // Cut in the middle of the 300 ms of silence before the 1500 ms sent.
  assert_eq!(
    (&part["from"], &part["to"], &part["more"]),
    (&json!(0), &json!(21_600), &json!(false)),
    "{part}"
  );
  assert_eq!(part["text"], "heard");
  assert!(part.get("afterMs").is_none(), "{part}");
  assert_eq!(part["timings"]["node"], "node-a", "{part}");
  assert_eq!(stand.asked.lock().unwrap().len(), 1, "one card holds the whole talk");
  assert!(stand.given.lock().unwrap().is_empty(), "the card is held between hearings");

  drop(socket);
  until("the card went back with the socket", async || !stand.given.lock().unwrap().is_empty()).await;
}

#[tokio::test]
async fn parts_ended_by_the_patience_come_in_order_and_touch() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (_stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (mut served, _node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let judge = stub(0.1, true);

  Arc::get_mut(&mut served.context).expect("nothing else holds it yet").turns = Turns(judge.clone());

  let engine = serve(router(served)).await;
  let mut socket = open(engine, STREAM, TOKEN, None).await.expect("the socket opens");

  for pause in 1..=2 {
    sound(&mut socket, 500).await;
    tell(&mut socket, "pause").await;
    until("the pause is judged", async || *judge.asked.lock().unwrap() == pause).await;
    sound(&mut socket, 1_000).await;
    tell(&mut socket, "resume").await;
  }

  let first = next(&mut socket, "part").await;
  let second = next(&mut socket, "part").await;

  assert_eq!((&first["from"], &first["to"]), (&json!(0), &json!(13_600)), "{first}");
  assert_eq!((&second["from"], &second["to"]), (&json!(13_600), &json!(37_600)), "{second}");
  assert_eq!((&first["more"], &second["more"]), (&json!(true), &json!(true)));
  assert!(second["afterMs"].is_u64(), "{second}");
  assert!(second["id"].as_i64() > first["id"].as_i64());
}

#[tokio::test]
async fn a_judgement_of_a_pause_the_speaker_ended_cuts_nothing() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (_stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (mut served, _node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let judge = stub(0.95, false);

  Arc::get_mut(&mut served.context).expect("nothing else holds it yet").turns = Turns(judge.clone());

  let engine = serve(router(served)).await;
  let mut socket = open(engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 500).await;
  tell(&mut socket, "pause").await;
  until("the pause is judged", async || *judge.asked.lock().unwrap() == 1).await;
  next(&mut socket, "partial").await;
  tell(&mut socket, "resume").await;
  sound(&mut socket, 500).await;
  until("the speech after the pause is heard", async || {
    heard(&server).iter().any(|(samples, _)| *samples == 16_000)
  })
  .await;
  judge.open.add_permits(1);
  tell(&mut socket, "pause").await;

  let part = next(&mut socket, "part").await;

  // The second pause's own cut, not the first's at 5600.
  assert_eq!((&part["from"], &part["to"]), (&json!(0), &json!(13_600)), "{part}");
}

#[tokio::test]
async fn a_socket_opens_only_for_the_token_and_a_service_the_person_may_use_and_a_service_hears_whole_parts()
 {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let own = engine
    .register(
      Some("7"),
      json!({ "kind": "hearing", "provider": "both", "label": "mine", "address": "https://api.example.com/",
              "model": "model-h" }),
    )
    .await;
  let at = serve(engine.routes.clone()).await;
  let path = format!("{STREAM}&service={own}");

  assert_eq!(open(at, &path, "", Some("7")).await.err(), Some(401));
  assert_eq!(open(at, &path, TOKEN, Some("8")).await.err(), Some(409));
  assert_eq!(
    open(at, &STREAM.replace("patienceMs=1200", "patienceMs=100"), TOKEN, None).await.err(),
    Some(400)
  );

  let mut socket = open(at, &path, TOKEN, Some("7")).await.expect("its owner opens it");

  sound(&mut socket, 500).await;
  tell(&mut socket, "pause").await;
  // With the service's own judge and no model installed, only the patience ends a part.
  assert_eq!(next(&mut socket, "failed").await["code"], "turn-unjudged");
  sound(&mut socket, 1_000).await;

  loop {
    let Message::Text(said) = socket.next().await.expect("the socket stands").expect("a message") else {
      continue;
    };
    let event: Value = serde_json::from_str(&said).expect("an event");

    assert_ne!(event["type"], "partial", "{event}");

    if event["type"] == "part" {
      assert_eq!((&event["text"], &event["more"]), (&json!("model-h no key"), &json!(false)), "{event}");
      assert_eq!(event["timings"]["service"], own, "{event}");
      break;
    }
  }
}
