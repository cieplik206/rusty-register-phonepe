//! `POST /phonepe/webhook`: PhonePe's notification of an order. When the dashboard's webhook
//! username and password are configured, the `Authorization` header must be their SHA-256. The
//! notification only names the order: the plugin reads the order's status from PhonePe with the
//! merchant's credentials and settles what that status confirms. An answer other than 2xx makes
//! PhonePe deliver again, so only a status PhonePe could not give is answered with an error.

use laravel::prelude::*;
use serde_json::{Value, json};

use crate::client::webhook_authorized;
use crate::config::PhonePeConfig;
use crate::config::Settings;
use crate::payments::{Outcome, Source, attempt_of, record, refresh};

pub async fn store(request: Request) -> laravel::Result<Response> {
    let body = request.content().map(|body| body.to_vec()).unwrap_or_default();
    let authorization = request.header("Authorization").unwrap_or_default().to_owned();

    let Ok(notification) = serde_json::from_slice::<Value>(&body) else {
        return Ok(answer(StatusCode::BAD_REQUEST, "invalid"));
    };

    let event = notification["event"].as_str().unwrap_or_default().to_owned();
    let payload = &notification["payload"];
    let merchant_order_id = payload["merchantOrderId"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let state = payload["state"].as_str().map(str::to_owned);

    let env = PhonePeConfig::current();
    let credentials = env
        .webhook_username
        .as_deref()
        .zip(env.webhook_password.as_deref())
        .filter(|(username, password)| !username.trim().is_empty() && !password.trim().is_empty());

    if let Some((username, password)) = credentials
        && !webhook_authorized(username.trim(), password.trim(), &authorization)
    {
        tracing::warn!("phonepe: a webhook with a wrong authorization was refused");
        record(
            Source::Webhook,
            None,
            None,
            &merchant_order_id,
            Some(&event),
            state.as_deref(),
            "unauthorized",
        )
        .await?;

        return Ok(answer(StatusCode::UNAUTHORIZED, "unauthorized"));
    }

    if merchant_order_id.is_empty() {
        return Ok(answer(StatusCode::BAD_REQUEST, "invalid"));
    }

    let Some((payment, attempt)) = attempt_of(&merchant_order_id).await? else {
        tracing::warn!(merchant_order_id = %merchant_order_id, event = %event, "phonepe: a webhook for an unknown order");
        record(
            Source::Webhook,
            None,
            None,
            &merchant_order_id,
            Some(&event),
            state.as_deref(),
            "unknown_order",
        )
        .await?;

        return Ok(answer(StatusCode::OK, "ignored_unknown"));
    };

    let settings = Settings::load(payment.channel_code.as_deref(), None).await?;
    let merchant = payload["merchantId"]
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let configured = settings
        .credentials
        .as_ref()
        .map(|credentials| credentials.merchant_id.as_str());

    if merchant.is_some_and(|merchant| merchant != payment.merchant_id || Some(merchant) != configured) {
        tracing::warn!(
            attempt = attempt.id,
            "phonepe: a webhook of another merchant was refused"
        );
        record(
            Source::Webhook,
            Some(payment.id),
            Some(attempt.id),
            &merchant_order_id,
            Some(&event),
            state.as_deref(),
            "wrong_account",
        )
        .await?;

        return Ok(answer(StatusCode::FORBIDDEN, "wrong_account"));
    }

    if event.starts_with("pg.refund.") {
        record(
            Source::Webhook,
            Some(payment.id),
            Some(attempt.id),
            &merchant_order_id,
            Some(&event),
            state.as_deref(),
            "ignored_event",
        )
        .await?;

        return Ok(answer(StatusCode::OK, "ignored_event"));
    }

    let outcome = refresh(&attempt, Source::Webhook).await?;

    tracing::info!(attempt = attempt.id, event = %event, outcome = outcome.as_str(), "phonepe: webhook");

    Ok(match outcome {
        Outcome::Unknown => answer(StatusCode::SERVICE_UNAVAILABLE, outcome.as_str()),
        _ => answer(StatusCode::OK, outcome.as_str()),
    })
}

fn answer(status: StatusCode, outcome: &str) -> Response {
    (status, Json(json!({ "status": outcome }))).into_response()
}
