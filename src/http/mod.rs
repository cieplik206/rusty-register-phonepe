//! The shopper's payment pages, their returns from PhonePe and PhonePe's webhook, under the
//! `/phonepe` paths the core's PhonePe used.

pub mod payments;
pub mod returns;
pub mod webhook;

use laravel::http::middleware::PreventRequestForgery;
use laravel::prelude::*;
use laravel::routing::Router;
use rusty_register::http::middleware::shop::shop;
use serde_json::json;

use crate::lang;
use crate::models::PhonePePayment;
use crate::money;
use crate::payments::{Landing, Next};

/// The session key holding the payment this browser opened last.
pub const PENDING_KEY: &str = "phonepe.pending";

pub fn routes(route: &mut Router) {
    route.middleware(shop).group(|route| {
        route.get("/phonepe/pay/{reference}", payments::show);
        route.post("/phonepe/pay/{reference}", payments::store);
        route.get("/phonepe/redirect", returns::redirect);
        route.get("/phonepe/cancel", returns::cancel);
        route
            .get("/phonepe/callback", returns::callback)
            .without_middleware::<PreventRequestForgery>();
        route
            .post("/phonepe/callback", returns::callback)
            .without_middleware::<PreventRequestForgery>();
    });

    route
        .post("/phonepe/webhook", webhook::store)
        .without_middleware::<PreventRequestForgery>();
}

/// The payment a link names, or a 404.
async fn payment_of(reference: &str) -> laravel::Result<PhonePePayment> {
    PhonePePayment::query()
        .filter(PhonePePayment::reference.eq(reference))
        .first()
        .await?
        .or_abort(404)
}

/// The response for where the shopper goes next.
async fn respond(
    session: &Session,
    payment: &PhonePePayment,
    next: Next,
    check_url: String,
) -> laravel::Result<Response> {
    match next {
        Next::PhonePe(url) => Ok(Redirect::to(url).status(303).into_response()),
        Next::Land(landing) => land(session, payment, landing, check_url).await,
    }
}

/// The storefront's order confirmation for a paid order, else the plugin's page of where the
/// payment stands.
async fn land(
    session: &Session,
    payment: &PhonePePayment,
    landing: Landing,
    check_url: String,
) -> laravel::Result<Response> {
    if landing == Landing::Paid {
        session.flash("order_id", payment.order_key());
        session.flash("success", lang::get("app.response.payment-success"));
        session.forget(PENDING_KEY);

        return Ok(rusty_register::support::routes::redirect("shop.checkout.onepage.success")?.into_response());
    }

    let order = rusty_register::models::sales::Order::find_or_fail(payment.order_key()).await?;
    let pay_url = route!(payments::show, payment.reference.as_str())?;

    let (mode, message, continue_url, retry_number) = match landing {
        Landing::Waiting(url) => ("waiting", lang::get("app.status.waiting"), url, None),
        Landing::Failed { next } => ("failed", lang::get("app.status.failed"), None, Some(next)),
        Landing::Canceled => ("canceled", lang::get("app.status.canceled"), None, None),
        Landing::Unavailable => ("unavailable", lang::get("app.status.unavailable"), None, None),
        Landing::Paid => unreachable!("a paid order lands on the confirmation"),
    };

    Ok(view(
        "phonepe::status",
        json!({
            "lang": lang::all(),
            "title": lang::get_with("app.status.title", &[("order", &order.increment_id)]),
            "amount": lang::get_with("app.status.amount", &[("amount", &money::format(payment.amount))]),
            "mode": mode,
            "message": message,
            "check_url": check_url,
            "continue_url": continue_url,
            "retry_action": pay_url,
            "retry_number": retry_number,
            "cart_url": rusty_register::support::routes::url("shop.checkout.cart.index", vec![])?,
        }),
    )
    .into_response())
}
