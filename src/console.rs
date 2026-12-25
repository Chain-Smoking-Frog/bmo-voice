//! The console face the service serves (`docs/boundary-api.md`, 「The console face」), through bmo-chat's
//! `bmo-console-face`: the manifest of the bundle that holds the briefing's player and the hearing corrections, over
//! the bundle build's folder, answered to the service's token or the key of the console the account service answers
//! for.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use bmo_console_face::{BundleFolder, Call, Console, ConsoleCredential, ConsoleFace, ConsoleFaceError};

use crate::callers::VIEWER;
use crate::units::web::Web;

/// The manifest fields this unit decides, as bmo-ui's console plugin contract names them.
const DECLARATION: &str = include_str!("console.json");

/// What a console holds to read the face.
const FACE: &str = "voice/console:root";

struct KeyedConsole(Web);

#[async_trait]
impl Console for KeyedConsole {
  async fn admits(&self, key: &str, _call: &Call<'_>) -> bool {
    self.0.caller_holds(key, VIEWER, FACE).await.unwrap_or(false)
  }
}

/// The face over the bundle built in `folder`, or why it cannot be served.
pub fn face(folder: &Path, token: &str, web: &Web) -> Result<ConsoleFace, ConsoleFaceError> {
  let bundle = BundleFolder::new(folder, "bundle.js", "words.json").with_stylesheet("bundle.css");
  let credential = ConsoleCredential::new(token).with_console(Arc::new(KeyedConsole(web.clone())));

  ConsoleFace::new(DECLARATION, &bundle, credential)
}
