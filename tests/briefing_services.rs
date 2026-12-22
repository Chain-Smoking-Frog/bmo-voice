//! A briefing said by a registered speech service (`docs/boundary-api.md`, 「Briefings」): its sound is read from its
//! first piece on as a WAV, it is kept as OGG once whole, and a service that is another's takes no line.

use std::io;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use bmo_voice::context::{Clocks, Context};
use bmo_voice::http::{Served, router};
use bmo_voice::speech::services::Services;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tower::ServiceExt;

use super::briefings::{SPOKEN, TOKEN, ended};
use super::scratch::Scratch;
use super::speech_road::{NAMED, declaration, sound, voice};
use super::speech_services::engine_of;

type Piece = io::Result<Vec<u8>>;

struct Pieces(Mutex<Option<mpsc::UnboundedReceiver<Piece>>>);

async fn speech(State(pieces): State<Arc<Pieces>>) -> Response {
  let receiver = pieces.0.lock().unwrap().take().expect("the service is asked once");
  let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
    receiver.recv().await.map(|piece| (piece, receiver))
  });

  Response::new(Body::from_stream(stream))
}

#[tokio::test]
async fn a_briefing_of_a_registered_service_is_heard_from_its_first_piece_and_kept_once_whole() {
  let scratch = Scratch::new().await;
  let (pieces, receiver) = mpsc::unbounded_channel();
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");
  let service = Router::new().fallback(speech).with_state(Arc::new(Pieces(Mutex::new(Some(receiver)))));

  tokio::spawn(async move { axum::serve(listener, service).await });

  let engine = engine_of(&scratch, Services::default(), Clocks::default()).await;

  voice(
    &engine.context,
    "voice-api",
    &declaration("[::1]:9".parse().expect("an address"), NAMED),
  )
  .await;

  let id = engine
    .register(
      None,
      json!({ "kind": "speech", "provider": "openai-compatible", "label": "ours", "address": format!("http://{at}/v1"),
              "model": "model-a", "voice": "voice-x", "people": ["user:7"] }),
    )
    .await;

  // An encoder that keeps what it was handed beside an OGG of its own.
  let synth = scratch.root.join("synth");
  let kept = scratch.root.join("handed.wav");

  std::fs::create_dir_all(&synth).expect("the synth folder is made");
  std::fs::write(scratch.root.join("made.ogg"), sound()).expect("an OGG");
  std::fs::write(
    synth.join("voice-tool.py"),
    format!(
      "import json, shutil, sys\nasked = json.load(sys.stdin)['arguments']\n\
       shutil.copy(asked['from_wav'], {kept:?})\nshutil.copy({:?}, asked['out'])\nprint(json.dumps({{}}))\n",
      scratch.root.join("made.ogg")
    ),
  )
  .expect("the encoder stands");

  let mut context: Context = (*engine.context).clone();

  context.settings.synth = Some(synth);

  let routes = router(Served {
    context: Arc::new(context),
    ..engine.served.clone()
  });
  let asked = |person: &str| {
    let body = json!({ "voiceName": "voice-api", "text": "The backup finished.", "spoken": SPOKEN, "language": "ko",
                       "chatId": -500, "kind": "speech", "service": id });
    let request = Request::post("/briefings")
      .header("authorization", format!("Bearer {TOKEN}"))
      .header("content-type", "application/json")
      .header("owner-key", person)
      .body(Body::from(body.to_string()))
      .expect("a request");
    let routes = routes.clone();

    async move {
      let answer = routes.oneshot(request).await.expect("an answer");
      let status = answer.status();
      let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");

      (status, serde_json::from_slice::<Value>(&bytes).expect("it reads"))
    }
  };
  let (status, refused) = asked("8").await;

  assert_eq!(
    (status, &refused["code"]),
    (StatusCode::CONFLICT, &json!("service-not-allowed")),
    "{refused}"
  );

  let (status, briefing) = asked("7").await;

  assert_eq!(status, StatusCode::CREATED, "{briefing}");

  let briefing = briefing["id"].as_i64().expect("an id");
  let (first, rest) = (vec![1_u8; 4_800], vec![2_u8; 4_800]);

  pieces.send(Ok(first.clone())).expect("the service is listening");

  let read = async || {
    let request = Request::get(format!("/briefings/{briefing}/sound"))
      .header("authorization", format!("Bearer {TOKEN}"))
      .body(Body::empty())
      .expect("a request");

    routes.clone().oneshot(request).await.expect("an answer")
  };
  let mut growing = read().await;

  for _ in 0..400 {
    if growing.status() == StatusCode::OK {
      break;
    }

    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    growing = read().await;
  }

  assert_eq!(growing.headers()[header::CONTENT_TYPE], "audio/wav");

  let mut growing = growing.into_body().into_data_stream();
  let mut heard = Vec::new();

  // The head and the first piece come while the service is still speaking.
  while heard.len() < 44 + first.len() {
    heard.extend_from_slice(&growing.next().await.expect("the sound goes on").expect("bytes"));
  }

  assert_eq!(&heard[..4], b"RIFF");
  assert_eq!(&heard[44..], first);

  pieces.send(Ok(rest.clone())).expect("the service is listening");
  drop(pieces);

  while let Some(bytes) = growing.next().await {
    heard.extend_from_slice(&bytes.expect("bytes"));
  }

  assert_eq!(&heard[44..], [first, rest].concat());

  let over = ended(&routes, briefing).await;

  assert_eq!(over["state"], "done", "{over}");
  assert_eq!(std::fs::read(&kept).expect("the encoder was handed it")[44..], heard[44..]);

  let done = read().await;

  assert_eq!(done.headers()[header::CONTENT_TYPE], "audio/ogg");
}
