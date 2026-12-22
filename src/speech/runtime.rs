//! The ONNX runtime's environment, which a process holds one of: every model the voice runs in its own process opens
//! its session on it.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;

use crate::settings::Settings;

// Where the runtime's library stands in a release (testbed.toml, `onnx-runtime`).
const LIBRARY: &str = "lib/onnxruntime/libonnxruntime.so";

static HELD: Mutex<Option<Environment>> = Mutex::new(None);

/// The process's environment, made on the first call.
pub fn environment() -> Result<Environment, String> {
  let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);

  if let Some(environment) = &*held {
    return Ok(environment.clone());
  }

  // A library that did not load is told in words: an `ort::Error` cannot be made without one.
  let library = Settings::release_folder().map_err(|why| why.to_string())?.join(LIBRARY);
  let environment = ort::init_from(&library)
    .map_err(|why| format!("the ONNX runtime did not load from {}: {why}", library.display()))?
    .build()
    .map_err(|why| format!("the ONNX runtime did not start: {why}"))?;

  *held = Some(environment.clone());

  Ok(environment)
}

/// A session on the model at `file`, `model` naming it in a refusal; where `intra_threads` is none the runtime sizes
/// the threads within one operation.
pub fn opened(file: &Path, model: &str, intra_threads: Option<usize>) -> Result<Session, String> {
  if !file.is_file() {
    return Err(format!("the {model} model is not installed: there is no {}", file.display()));
  }

  let refused = |why: String| format!("the {model} model did not open: {why}");
  let environment = environment().map_err(refused)?;
  let session = || -> ort::Result<Session> {
    let mut builder = Session::builder(&environment)?
      .with_optimization_level(GraphOptimizationLevel::All)?
      .with_inter_threads(1)?;

    if let Some(threads) = intra_threads {
      builder = builder.with_intra_threads(threads)?;
    }

    builder.commit_from_file(file)
  };

  session().map_err(|why| refused(why.to_string()))
}
