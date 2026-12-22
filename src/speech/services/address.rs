//! Where a registered service may be called. A person's own registration reaches an `https` address of the
//! internet's alone, judged as it is saved, as it is called and as its name is resolved; the platform's may stand
//! anywhere. No call follows a redirect.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use url::{Host, Url};

/// Whether an address is one of the internet's: none of this machine's loopback, a private, link-local, shared or
/// unspecified network, nor a multicast or broadcast address.
pub fn public(address: IpAddr) -> bool {
  match address {
    IpAddr::V4(v4) => {
      let [first, second, ..] = v4.octets();

      !(v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_documentation()
        || first == 0
        || (first == 100 && (64..128).contains(&second)))
    }
    IpAddr::V6(v6) => {
      if let Some(v4) = v6.to_ipv4_mapped() {
        return public(IpAddr::V4(v4));
      }

      let head = v6.segments()[0];

      !(v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        || (head & 0xfe00) == 0xfc00
        || (head & 0xffc0) == 0xfe80)
    }
  }
}

/// A service's address as it may be registered by `owner`, none being the platform: `http` or `https` with a host,
/// and no credentials, query or fragment; a person's own `https` alone, and no address written as numbers that is not
/// the internet's.
pub fn checked(owner: Option<i64>, address: &str) -> Result<Url, String> {
  let parsed = Url::parse(address).map_err(|why| format!("the address does not read: {why}"))?;
  let schemes: &[&str] = if owner.is_some() { &["https"] } else { &["http", "https"] };

  if !schemes.contains(&parsed.scheme()) {
    return Err(format!("the address is to begin with {}", schemes.join(" or ")));
  }

  if !parsed.username().is_empty()
    || parsed.password().is_some()
    || parsed.query().is_some()
    || parsed.fragment().is_some()
  {
    return Err("the address holds no credentials, query or fragment".to_owned());
  }

  let numbered = match parsed.host() {
    Some(Host::Ipv4(v4)) => Some(IpAddr::V4(v4)),
    Some(Host::Ipv6(v6)) => Some(IpAddr::V6(v6)),
    Some(Host::Domain(_)) => None,
    None => return Err("the address names no host".to_owned()),
  };

  if owner.is_some() && numbered.is_some_and(|at| !public(at)) {
    return Err("the address stands on a private network".to_owned());
  }

  Ok(parsed)
}

// Resolves a name to its addresses only where every one of them is the internet's.
struct PublicOnly;

impl Resolve for PublicOnly {
  fn resolve(&self, name: Name) -> Resolving {
    Box::pin(async move {
      let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();

      if found.iter().any(|at| !public(at.ip())) {
        return Err(format!("{} stands on a private network", name.as_str()).into());
      }

      Ok(Box::new(found.into_iter()) as Addrs)
    })
  }
}

/// The two clients of the registered services, one for a person's own and one for the platform's, each keeping its
/// connections.
#[derive(Clone, Debug)]
pub struct Clients {
  own: reqwest::Client,
  platform: reqwest::Client,
}

fn builder() -> reqwest::ClientBuilder {
  reqwest::Client::builder().redirect(Policy::none())
}

fn built(builder: reqwest::ClientBuilder) -> reqwest::Client {
  // As `reqwest::Client::new`: only a TLS backend that cannot start fails here.
  builder.build().expect("the HTTP client stands")
}

impl Default for Clients {
  fn default() -> Self {
    Self {
      // A proxy would resolve the name itself, past the resolver.
      own: built(builder().https_only(true).no_proxy().dns_resolver(Arc::new(PublicOnly))),
      platform: built(builder()),
    }
  }
}

impl Clients {
  pub fn of(&self, owner: Option<i64>, address: &str) -> Result<&reqwest::Client, String> {
    checked(owner, address)?;

    Ok(if owner.is_some() { &self.own } else { &self.platform })
  }
}
