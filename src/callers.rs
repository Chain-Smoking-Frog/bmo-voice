//! What a unit's own key reaches (`docs/boundary-api.md`, 「Who calls」): a call whose bearer is not the service's
//! token is judged on the first segment of its path, the relation the account service holds for the unit on it, and,
//! where the call names a person, that the unit acts for them.

use axum::http::{HeaderMap, Method, StatusCode};

use crate::http::Refused;
use crate::units::web::Web;

/// The health route.
pub const HEALTH: &str = "voice/health:root";
/// The script studio's screen.
pub const STUDIO: &str = "voice/studio:screen";

pub const VIEWER: &str = "viewer";
pub const EDITOR: &str = "editor";
const ACT_FOR: &str = "act_for";

/// Lets the call under `key` on where the unit holds the route's relation. A service that does not answer is the
/// call's fault, and never a yes.
pub async fn admit(
  web: &Web,
  key: &str,
  method: &Method,
  path: &str,
  headers: &HeaderMap,
) -> Result<(), Refused> {
  let (relation, object) = asked(method, path);
  let person = owner(headers)?.map(|id| format!("voice/user:{id}"));
  // No person holds a voice route, so the unit's line and its acting for the person are each asked without `for`.
  let own = web.caller_holds(key, relation, &object);
  let acting = async {
    match &person {
      Some(person) => web.caller_holds(key, ACT_FOR, person).await,
      None => Ok(true),
    }
  };
  let (own, acting) = tokio::join!(own, acting);

  match own.and_then(|own| Ok(acting? && own)) {
    Ok(true) => Ok(()),
    Ok(false) => Err(forbidden(format!("the call's key does not hold {relation} on {object}"))),
    Err(why) => Err(Refused::new(StatusCode::BAD_GATEWAY, "access-unchecked", why.to_string())),
  }
}

/// The relation a route asks and the object it asks it on.
fn asked(method: &Method, path: &str) -> (&'static str, String) {
  if path == "/health" {
    return (VIEWER, HEALTH.to_owned());
  }

  let relation = if method == Method::GET || method == Method::HEAD { VIEWER } else { EDITOR };
  let segment = path.split('/').nth(1).unwrap_or_default();

  (relation, format!("voice/route:{segment}"))
}

/// The account `Owner-Key` names; none where the call names nobody, and a refusal where it names no account.
pub fn owner(headers: &HeaderMap) -> Result<Option<i64>, Refused> {
  let Some(named) = headers.get("owner-key") else {
    return Ok(None);
  };

  named
    .to_str()
    .ok()
    .and_then(|value| value.trim().parse::<i64>().ok())
    .filter(|id| *id > 0)
    .map(Some)
    .ok_or_else(|| forbidden("the Owner-Key names no account".to_owned()))
}

fn forbidden(why: String) -> Refused {
  Refused::new(StatusCode::FORBIDDEN, "forbidden", why)
}
