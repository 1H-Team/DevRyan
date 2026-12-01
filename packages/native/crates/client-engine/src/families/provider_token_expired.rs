//! `packages/ui/src/lib/messages/providerTokenExpired.ts` (family `provider-token-expired`, package C12): an expired
//! provider sign-in that cannot be refreshed. session-failure inlines this module.

use crate::js::{Js, Value, s, string};
use crate::plant;

pub const EXPORTS: &[&str] = &["isLikelyProviderTokenExpired"];

pub const PROVIDER_TOKEN_EXPIRED_MESSAGE: &str =
    "This provider's sign-in has expired and could not be refreshed automatically. Reconnect it in Settings \u{2192} Providers, then retry.";

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    match export {
        "isLikelyProviderTokenExpired" => Some(Ok(Value::Bool(is_likely_provider_token_expired(&super::arg(args, 0))))),
        _ => None,
    }
}

/// `value.toLowerCase().trim()`.
pub(crate) fn detail(text: &[u16]) -> Vec<u16> {
    string::trim(&string::to_lower_case(text)).to_vec()
}

/// `isLikelyProviderTokenExpired(value)`.
pub(crate) fn is_likely_provider_token_expired(value: &Value) -> bool {
    let Value::String(text) = value else { return false };
    let detail = if plant::on("provider-token-expired-case-kept") {
        string::trim(text).to_vec()
    } else {
        detail(text)
    };
    if detail.is_empty() {
        return false;
    }
    let mut phrases = vec![
        "token is expired",
        "token has expired",
        "authentication token is expired",
        "could not be refreshed",
    ];
    if !plant::on("provider-token-expired-session-ignored") {
        phrases.push("session expired");
    }
    if plant::on("provider-token-expired-first-only") {
        phrases.truncate(1);
    }
    if plant::on("provider-token-expired-refresh-ignored") {
        phrases.retain(|phrase| *phrase != "could not be refreshed");
    }
    if plant::on("provider-token-expired-plain-expired") {
        phrases.push("expired");
    }
    if plant::on("provider-token-expired-prefix-only") {
        return phrases.iter().any(|phrase| detail.starts_with(&s(phrase)));
    }
    if plant::on("provider-token-expired-inverted") {
        return !phrases.iter().any(|phrase| string::index_of(&detail, &s(phrase)).is_some());
    }
    phrases.iter().any(|phrase| string::index_of(&detail, &s(phrase)).is_some()) || plant::on("provider-token-expired-always")
}
