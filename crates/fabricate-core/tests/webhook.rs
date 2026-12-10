//! Webhook: a signed GitHub delivery becomes one inbox event, and
//! anything that fails the signature check or is not JSON is refused.

use fabricate_core::hmac::hmac_sha256;
use fabricate_core::webhook::{translate, Delivery, WebhookError};

const SECRET: &str = "s3cr3t";
const DELIVERY_ID: &str = "11111111-2222-3333-4444-555555555555";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `X-Hub-Signature-256` for `body` under `secret`.
fn sign(secret: &str, body: &[u8]) -> String {
    format!("sha256={}", hex(&hmac_sha256(secret.as_bytes(), body)))
}

fn delivery(event: &str, body: serde_json::Value, secret: &str) -> Delivery {
    let body = body.to_string().into_bytes();
    Delivery {
        event: event.to_owned(),
        id: DELIVERY_ID.to_owned(),
        signature: sign(secret, &body),
        body,
    }
}

#[test]
fn a_signed_issue_opened_becomes_forge_issue_opened() {
    let body = serde_json::json!({
        "action": "opened",
        "issue": {
            "number": 42,
            "title": "The oven is on fire",
            "labels": [{"name": "bug"}, {"name": "p1"}],
            "html_url": "https://github.com/tomtom87/fabricate/issues/42"
        },
        "repository": {"full_name": "tomtom87/fabricate"},
        "sender": {"login": "tomtom87"}
    });
    let ev = translate(SECRET, &delivery("issues", body, SECRET))
        .expect("a signed delivery translates")
        .expect("issues/opened maps to an event");
    assert_eq!(ev.kind, "forge.issue.opened");
    assert_eq!(ev.source, "forge");
    assert_eq!(ev.payload["repo"], "tomtom87/fabricate");
    assert_eq!(ev.payload["number"], 42);
    assert_eq!(ev.payload["title"], "The oven is on fire");
    assert_eq!(ev.payload["labels"], serde_json::json!(["bug", "p1"]));
    assert_eq!(
        ev.payload["url"],
        "https://github.com/tomtom87/fabricate/issues/42"
    );
    assert_eq!(ev.payload["sender"], "tomtom87");
    assert_eq!(ev.payload["delivery"], DELIVERY_ID);
}

#[test]
fn a_bad_or_missing_signature_is_refused() {
    let body = serde_json::json!({
        "action": "opened",
        "issue": {"number": 1, "title": "t"}
    });
    let raw = body.to_string().into_bytes();

    // Right shape, wrong digest.
    let d = Delivery {
        event: "issues".to_owned(),
        id: DELIVERY_ID.to_owned(),
        signature: format!("sha256={}", "00".repeat(32)),
        body: raw.clone(),
    };
    assert_eq!(translate(SECRET, &d), Err(WebhookError::BadSignature));

    // A digest computed under a different secret.
    let d = Delivery {
        event: "issues".to_owned(),
        id: DELIVERY_ID.to_owned(),
        signature: sign("other", &raw),
        body: raw.clone(),
    };
    assert_eq!(translate(SECRET, &d), Err(WebhookError::BadSignature));

    // Missing signature.
    let d = Delivery {
        event: "issues".to_owned(),
        id: DELIVERY_ID.to_owned(),
        signature: String::new(),
        body: raw.clone(),
    };
    assert_eq!(translate(SECRET, &d), Err(WebhookError::BadSignature));

    // Malformed: no `sha256=` prefix.
    let d = Delivery {
        event: "issues".to_owned(),
        id: DELIVERY_ID.to_owned(),
        signature: hex(&hmac_sha256(SECRET.as_bytes(), &raw)),
        body: raw,
    };
    assert_eq!(translate(SECRET, &d), Err(WebhookError::BadSignature));
}

#[test]
fn an_empty_secret_is_refused() {
    let body = serde_json::json!({
        "action": "opened",
        "issue": {"number": 1, "title": "t"}
    });
    let d = delivery("issues", body, SECRET);
    assert_eq!(translate("", &d), Err(WebhookError::NoSecret));
}

#[test]
fn a_merged_pull_request_is_forge_pr_merged() {
    let body = serde_json::json!({
        "action": "closed",
        "pull_request": {
            "number": 7,
            "title": "Fix the oven",
            "merged": true,
            "html_url": "https://github.com/tomtom87/fabricate/pull/7"
        },
        "repository": {"full_name": "tomtom87/fabricate"},
        "sender": {"login": "tomtom87"}
    });
    let ev = translate(SECRET, &delivery("pull_request", body, SECRET))
        .expect("a signed delivery translates")
        .expect("a closed merged PR maps to an event");
    assert_eq!(ev.kind, "forge.pr.merged");
    assert_eq!(ev.payload["number"], 7);
    assert_eq!(ev.payload["title"], "Fix the oven");
}

#[test]
fn a_closed_unmerged_pull_request_is_forge_pr_closed() {
    let body = serde_json::json!({
        "action": "closed",
        "pull_request": {
            "number": 8,
            "title": "Abandoned work",
            "merged": false,
            "html_url": "https://github.com/tomtom87/fabricate/pull/8"
        },
        "repository": {"full_name": "tomtom87/fabricate"},
        "sender": {"login": "tomtom87"}
    });
    let ev = translate(SECRET, &delivery("pull_request", body, SECRET))
        .expect("a signed delivery translates")
        .expect("a closed unmerged PR maps to an event");
    assert_eq!(ev.kind, "forge.pr.closed");
    assert_eq!(ev.payload["number"], 8);
}

#[test]
fn ping_and_unknown_events_and_actions_are_ignored() {
    let ping = serde_json::json!({"zen": "Make it work, make it right."});
    assert_eq!(translate(SECRET, &delivery("ping", ping, SECRET)), Ok(None));

    let push = serde_json::json!({"ref": "refs/heads/main"});
    assert_eq!(translate(SECRET, &delivery("push", push, SECRET)), Ok(None));

    // Known event, unmapped action.
    let edited = serde_json::json!({
        "action": "edited",
        "issue": {"number": 1, "title": "t"}
    });
    assert_eq!(
        translate(SECRET, &delivery("issues", edited, SECRET)),
        Ok(None)
    );

    // Known event, unmapped action.
    let ready = serde_json::json!({
        "action": "ready_for_review",
        "pull_request": {"number": 2, "title": "t"}
    });
    assert_eq!(
        translate(SECRET, &delivery("pull_request", ready, SECRET)),
        Ok(None)
    );
}

#[test]
fn a_non_json_body_is_a_bad_body() {
    let raw = b"this is not json".to_vec();
    let d = Delivery {
        event: "issues".to_owned(),
        id: DELIVERY_ID.to_owned(),
        signature: sign(SECRET, &raw),
        body: raw,
    };
    assert_eq!(translate(SECRET, &d), Err(WebhookError::BadBody));
}
