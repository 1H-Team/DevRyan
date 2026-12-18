//! `packages/ui/src/sync/session-failure.ts` (family `session-failure`, package C12): bounded session failure
//! classifications, cancellations, and the reset time of a limited provider. Inlined: `lib/executionFailure`
//! (execution-failure's code), `lib/messages/providerTokenExpired` (provider-token-expired's code),
//! `lib/messages/providerAuthError` and `@devryan/shared-runtime/lib/free-tier-rejection.js` (here: no test calls
//! them directly, so they have no family). The shared-runtime pattern lies outside the regex census's scope (it is no
//! `packages/ui` source); it is a plain literal of the engine's subset, compiled when first used.

use crate::js::regex::Literal;
use crate::js::{Js, Str, Value, get_opt, s, strict_equals, string, to_string};
use crate::plant;

use super::execution_failure::{describe_execution_failure, describe_execution_recovery_failure};
use super::provider_token_expired::{PROVIDER_TOKEN_EXPIRED_MESSAGE, detail, is_likely_provider_token_expired};
use super::store::record;

pub const EXPORTS: &[&str] = &["isSessionCancellation", "describeSessionFailure", "sessionFailureRetryAt"];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let arg = |index| super::arg(args, index);
    Some(match export {
        "isSessionCancellation" => Ok(Value::Bool(is_session_cancellation(&arg(0)))),
        "describeSessionFailure" => describe_session_failure(&arg(0)).map(|(code, message)| failure(&code, &message)),
        "sessionFailureRetryAt" => session_failure_retry_at(&arg(0), &arg(1)),
        _ => return None,
    })
}

const PROVIDER_AUTH_FAILURE_MESSAGE: &str = "Authentication failed for this provider. Please re-authenticate and retry.";

static LOCAL_EXECUTION: Literal = Literal::new(r"local_execution_|mutation_runtime_|capture_timeout", "");
static NATIVE_CREDENTIAL_CHANGED: Literal = Literal::new(r"\bnative_credential_changed\b", "");
static TRANSPORT_FAILED: Literal = Literal::new(r"chatgpt_siwc_stream_(?:failed|incomplete)\b|Failed to read [^\n]+ stream", "");
static TIMEOUT: Literal = Literal::new(r"TimeoutError|timed out|session_timeout", "");
static STATUS_401: Literal = Literal::new(r"\b401\b", "");
static FREE_TIER_REJECTED: Literal = Literal::new(r"free tier can only be used", "i");

fn failure(code: &str, message: &str) -> Value {
    record(&[("code", Value::str(code)), ("message", Value::str(message))])
}

/// `isSessionCancellation(error)`.
fn is_session_cancellation(error: &Value) -> bool {
    let name = get_opt(error, "name");
    name.is_str("AbortError")
        || (name.is_str("MessageAbortedError") && !plant::on("session-failure-aborted-message-not-cancelled"))
        || get_opt(error, "code").is_str("session_cancelled")
}

fn includes(text: &[u16], needle: &str) -> bool {
    string::index_of(text, &s(needle)).is_some()
}

/// `isLikelyProviderAuthFailure(value)` (`lib/messages/providerAuthError.ts`) for the failure text.
fn is_likely_provider_auth_failure(text: &[u16]) -> bool {
    let detail = detail(text);
    if detail.is_empty() {
        return false;
    }
    if [
        "token refresh failed",
        "provider_authentication",
        "unauthorized",
        "invalid token",
        "expired token",
    ]
    .iter()
    .any(|phrase| includes(&detail, phrase))
    {
        return true;
    }
    let has_oauth = includes(&detail, "oauth");
    let has_oauth_failure = includes(&detail, "failed") || includes(&detail, "invalid") || includes(&detail, "expired");
    if has_oauth && has_oauth_failure {
        return true;
    }
    let has_401 = STATUS_401.test(&detail);
    let has_auth_context = includes(&detail, "auth") || includes(&detail, "token") || includes(&detail, "unauthorized");
    has_401 && (has_auth_context || plant::on("session-failure-bare-401-auth"))
}

/// `value ?? ''` in a template literal.
fn part(value: Value) -> Js<Str> {
    if value.is_nullish() { Ok(s("")) } else { to_string(&value) }
}

/// `list.includes(providerCode ?? '')`.
fn listed(code: &Value, list: &[&str]) -> bool {
    let code = if code.is_nullish() { Value::str("") } else { code.clone() };
    list.iter().any(|item| strict_equals(&Value::str(item), &code))
}

/// `describeSessionFailure(error)`: the code and the message.
pub(crate) fn describe_session_failure(error: &Value) -> Js<(String, String)> {
    let done = |code: &str, message: &str| Ok((code.to_owned(), message.to_owned()));
    if is_session_cancellation(error) && !plant::on("session-failure-cancellation-ignored") {
        return done("session_cancelled", "Request cancelled.");
    }
    let data = get_opt(error, "data");
    let text = string::concat(&[
        &part(get_opt(error, "code"))?,
        &s(" "),
        &part(get_opt(error, "message"))?,
        &s(" "),
        &part(get_opt(&data, "message"))?,
    ]);
    let text_value = Value::String(text.clone());
    if let Value::Object(recovery) = describe_execution_recovery_failure(&text_value)? {
        let field = |key: &str| String::from_utf16_lossy(get_opt(&Value::Object(recovery.clone()), key).as_str().map_or(&[][..], |text| &text[..]));
        return Ok((field("code"), field("message")));
    }
    if let Some(execution) = describe_execution_failure(&text_value)?
        && !plant::on("session-failure-execution-ignored")
    {
        return Ok(("local_execution_failed".to_owned(), String::from_utf16_lossy(&execution)));
    }
    if LOCAL_EXECUTION.test(&text) {
        return done(
            "local_execution_failed",
            "Local tool execution could not start or finish. Review failed tools before sending another prompt.",
        );
    }
    let code = get_opt(error, "code");
    if code.is_str("provider_credentials_changed") || NATIVE_CREDENTIAL_CHANGED.test(&text) {
        return done(
            "provider_credentials_changed",
            "The provider account changed while this request was being prepared. Check the selected account in Providers, then retry.",
        );
    }
    let token_first = !plant::on("session-failure-auth-before-token");
    let auth = |provider_code: &Value, provider_type: &Value| -> bool {
        code.is_str("provider_auth_failed")
            || provider_type.is_str("provider.auth")
            || get_opt(error, "name").is_str("ProviderAuthError")
            || strict_equals(&get_opt(&data, "statusCode"), &Value::Number(401.0))
            || (strict_equals(&get_opt(&data, "statusCode"), &Value::Number(403.0)) && !plant::on("session-failure-403-not-auth"))
            || listed(
                provider_code,
                &[
                    "invalid_api_key",
                    "invalid_authentication",
                    "authentication_error",
                    "subscription_sharing_invalid_user",
                    "chatpass_v2_scope_not_authorized",
                    "chatpass_v2_invalid_authorization_context",
                ],
            )
            || is_likely_provider_auth_failure(&text)
    };
    let token = code.is_str("provider_token_expired") || is_likely_provider_token_expired(&text_value);
    let provider_code = get_opt(&data, "providerCode");
    let provider_type = get_opt(&data, "v2Type");
    if !token_first && auth(&provider_code, &provider_type) {
        return done("provider_auth_failed", PROVIDER_AUTH_FAILURE_MESSAGE);
    }
    if token {
        return done("provider_token_expired", PROVIDER_TOKEN_EXPIRED_MESSAGE);
    }
    if code.is_str("provider_request_unsupported")
        || provider_type.is_str("provider.unsupported-operation")
        || listed(
            &provider_code,
            &[
                "subscription_sharing_user_not_eligible",
                "subscription_sharing_unsupported_capability",
                "subscription_sharing_route_not_supported",
                "unsupported_parameter",
                "unsupported_value",
                "unsupported_capability",
                "model_not_found",
            ],
        )
    {
        return done(
            "provider_request_unsupported",
            "The selected provider connection does not support this request. Check the model and options, or choose another connection, then retry.",
        );
    }
    let free_tier = FREE_TIER_REJECTED.test(&text) && (!plant::on("session-failure-free-tier-case-sensitive") || includes(&text, "free tier can only be used"));
    if code.is_str("provider_free_limit") || provider_type.is_str("provider.free-limit") || free_tier {
        return done(
            "provider_free_limit",
            "The model's free tier is used up or does not allow this request. Choose a paid model or another provider connection, then retry.",
        );
    }
    if auth(&provider_code, &provider_type) {
        return done("provider_auth_failed", PROVIDER_AUTH_FAILURE_MESSAGE);
    }
    if code.is_str("provider_quota_exceeded")
        || provider_type.is_str("provider.quota")
        || listed(
            &provider_code,
            &[
                "subscription_sharing_usage_limit_exceeded",
                "insufficient_quota",
                "quota_exceeded",
                "usage_limit_exceeded",
            ],
        )
    {
        return done(
            "provider_quota_exceeded",
            "The selected provider account has reached its usage limit. Check its usage or choose another account, then retry.",
        );
    }
    if code.is_str("provider_rate_limited")
        || provider_type.is_str("provider.rate-limit")
        || listed(&provider_code, &["rate_limit_exceeded", "too_many_requests"])
    {
        return done("provider_rate_limited", "The provider is limiting requests. Wait briefly, then retry.");
    }
    if code.is_str("provider_transport_failed")
        || provider_type.is_str("provider.transport")
        || provider_type.is_str("provider.timeout")
        || listed(
            &provider_code,
            &["subscription_sharing_usage_unavailable", "subscription_sharing_user_unavailable"],
        )
        || (TRANSPORT_FAILED.test(&text) && !plant::on("session-failure-transport-text-ignored"))
    {
        return done(
            "provider_transport_failed",
            "The provider connection was interrupted before the response finished. Retry the request.",
        );
    }
    if code.is_str("output_limit") || get_opt(error, "name").is_str("MessageOutputLengthError") || provider_type.is_str("output-limit") {
        return done(
            "output_limit",
            "The response kept reaching the model's output limit. Ask for a shorter answer or continue in smaller steps.",
        );
    }
    let named = string::concat(&[&part(get_opt(error, "name"))?, &s(" "), &text]);
    if TIMEOUT.test(if plant::on("session-failure-timeout-name-ignored") { &text } else { &named }) {
        return done(
            "session_timeout",
            "The request timed out. Review failed tools before continuing; their effects may be unknown.",
        );
    }
    done(
        "session_failed",
        "The request failed. Review the conversation and failed tools before continuing.",
    )
}

/// `sessionFailureRetryAt(error, at)`.
pub(crate) fn session_failure_retry_at(error: &Value, at: &Value) -> Js {
    let (code, _) = describe_session_failure(error)?;
    let mut reset = vec!["provider_rate_limited", "provider_quota_exceeded"];
    if !plant::on("session-failure-free-limit-no-reset") {
        reset.push("provider_free_limit");
    }
    if !reset.contains(&code.as_str()) {
        return Ok(Value::Undefined);
    }
    let retry_at = get_opt(error, "retryAt");
    if let Value::Number(value) = retry_at
        && value.is_finite()
        && value > 0.0
        && !plant::on("session-failure-persisted-ignored")
    {
        return Ok(retry_at);
    }
    let after = get_opt(&get_opt(error, "data"), "retryAfterMs");
    match (&after, at) {
        (Value::Number(after), Value::Number(at)) if after.is_finite() && *after >= 0.0 && at.is_finite() => {
            Ok(Value::Number(if plant::on("session-failure-after-absolute") { *after } else { at + after }))
        }
        _ => Ok(Value::Undefined),
    }
}
