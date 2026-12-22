//! The ONNX runtime's environment, which a process holds one of: every model the voice runs in its own process opens
//! its session on it.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;

static HELD: Mutex<Option<Environment>> = Mutex::new(None);

/// The process's environment, made on the first call.
pub fn environment() -> ort::Result<Environment> {
  let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);

  if let Some(environment) = &*held {
    return Ok(environment.clone());
  }

  let environment = ort::init().build()?;

  *held = Some(environment.clone());

  Ok(environment)
}

/// A session on the model at `file`, `model` naming it in a refusal; where `intra_threads` is none the runtime sizes
/// the threads within one operation.
pub fn opened(file: &Path, model: &str, intra_threads: Option<usize>) -> Result<Session, String> {
  if !file.is_file() {
    return Err(format!("the {model} model is not installed: there is no {}", file.display()));
  }

  let session = || -> ort::Result<Session> {
    let environment = environment()?;
    let mut builder = Session::builder(&environment)?
      .with_optimization_level(GraphOptimizationLevel::All)?
      .with_inter_threads(1)?;

    if let Some(threads) = intra_threads {
      builder = builder.with_intra_threads(threads)?;
    }

    builder.commit_from_file(file)
  };

  session().map_err(|why| format!("the {model} model did not open: {why}"))
}
