//! The ONNX runtime's environment, which a process holds one of: every model the voice runs in its own process opens
//! its session on it.

use std::sync::{Mutex, PoisonError};

use ort::environment::Environment;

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
