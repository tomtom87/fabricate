//! Webhook: turn a signed GitHub delivery into an inbox event.
//!
//! The daemon receives one HTTP request per delivery and hands the headers
//! and the raw body to [`translate`]. It verifies the HMAC-SHA-256 signature
//! first and looks at nothing else until that passes, then maps the delivery
//! onto a `forge.*` event. No network, no timers: a pure function of the
//! secret and the delivery.

use crate::event::Event;
use crate::hmac;

/// One GitHub webhook delivery: the relevant headers and the raw body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    /// `X-GitHub-Event`, e.g. `issues`, `pull_request`, `ping`.
    pub event: String,
    /// `X-GitHub-Delivery`.
    pub id: String,
    /// `X-Hub-Signature-256`, of the form `sha256=<hex>`.
    pub signature: String,
    /// The raw request body, exactly as received.
    pub body: Vec<u8>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WebhookError {
    /// No secret is configured; a delivery cannot be verified.
    #[error("no webhook secret is configured")]
    NoSecret,
    /// The signature is missing, malformed or does not match the body.
    #[error("the delivery signature is missing, malformed or does not match the body")]
    BadSignature,
    /// The body is not JSON.
    #[error("the delivery body is not JSON")]
    BadBody,
}

/// Verify `delivery` under `secret` and map it onto an inbox event.
///
/// `ping` deliveries and events or actions that are not mapped yield
/// `Ok(None)`: they are ignored, not an error. Only an empty secret, a
/// failed signature check or a non-JSON body is an error.
pub fn translate(secret: &str, delivery: &Delivery) -> Result<Option<Event>, WebhookError> {
    if secret.is_empty() {
        return Err(WebhookError::NoSecret);
    }
    let hex = delivery
        .signature
        .strip_prefix("sha256=")
        .ok_or(WebhookError::BadSignature)?;
    if !hmac::verify_sha256_hex(secret.as_bytes(), &delivery.body, hex) {
        return Err(WebhookError::BadSignature);
    }
    let body: serde_json::Value =
        serde_json::from_slice(&delivery.body).map_err(|_| WebhookError::BadBody)?;

    if delivery.event == "ping" {
        return Ok(None);
    }
    let action = body.get("action").and_then(|v| v.as_str());
    let (thing, kind) = match (delivery.event.as_str(), action) {
        ("issues", Some(a)) if matches!(a, "opened" | "reopened" | "closed" | "labeled") => {
            (body.get("issue"), format!("forge.issue.{a}"))
        }
        ("pull_request", Some(a)) if matches!(a, "opened" | "reopened" | "synchronize") => {
            (body.get("pull_request"), format!("forge.pr.{a}"))
        }
        ("pull_request", Some("closed")) => {
            let merged = bool_field(body.get("pull_request"), "merged") == Some(true);
            let kind = if merged {
                "forge.pr.merged"
            } else {
                "forge.pr.closed"
            };
            (body.get("pull_request"), kind.to_owned())
        }
        _ => return Ok(None),
    };

    let payload = serde_json::json!({
        "repo": str_field(body.get("repository"), "full_name"),
        "number": num_field(thing, "number"),
        "title": str_field(thing, "title"),
        "labels": labels_of(thing),
        "url": str_field(thing, "html_url"),
        "sender": str_field(body.get("sender"), "login"),
        "delivery": delivery.id,
    });
    Ok(Some(
        Event::new(&kind, "forge", payload).expect("static kind is valid"),
    ))
}

fn str_field(obj: Option<&serde_json::Value>, key: &str) -> Option<String> {
    obj.and_then(|o| o.get(key))
        .and_then(|v| v.as_str())
        .map(str::to_owned)
}

fn num_field(obj: Option<&serde_json::Value>, key: &str) -> Option<u64> {
    obj.and_then(|o| o.get(key)).and_then(|v| v.as_u64())
}

fn bool_field(obj: Option<&serde_json::Value>, key: &str) -> Option<bool> {
    obj.and_then(|o| o.get(key)).and_then(|v| v.as_bool())
}

/// Label names; empty when the field is absent or not a list.
fn labels_of(obj: Option<&serde_json::Value>) -> Vec<String> {
    obj.and_then(|o| o.get("labels"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|l| l.get("name").and_then(|n| n.as_str()).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}
