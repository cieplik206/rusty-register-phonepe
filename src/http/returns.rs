//! The shopper back from PhonePe (`/phonepe/callback?merchantOrderId=..`), the core's cancel
//! route and its redirect route. Coming back proves nothing: the page asks PhonePe for the order's
//! status and settles only what that status confirms.

use laravel::prelude::*;
use rusty_register::http::handlers::shop::input;
use rusty_register::support::core::config::display;
use rusty_register::support::routes;

use super::{PENDING_KEY, land, payments};
use crate::lang;
use crate::payments::{self as payment_flow, Source, attempt_of, record};

/// `phonepe.callback`.
pub async fn callback(session: Session) -> laravel::Result<Response> {
    returned(&session).await
}

/// `phonepe.cancel`: where the shopper stands after leaving PhonePe, as for a return.
pub async fn cancel(session: Session) -> laravel::Result<Response> {
    returned(&session).await
}

/// `phonepe.redirect`: the payment this browser opened last, else the cart.
pub async fn redirect(session: Session) -> laravel::Result<Response> {
    match session.get::<String>(PENDING_KEY) {
        Some(reference) => Ok(Redirect::to(route!(payments::show, reference.as_str())?).into_response()),
        None => Ok(routes::redirect("shop.checkout.cart.index")?.into_response()),
    }
}

async fn returned(session: &Session) -> laravel::Result<Response> {
    let merchant_order_id = match input().get("merchantOrderId").map(display) {
        Some(id) if !id.trim().is_empty() => id.trim().to_owned(),
        _ => return to_cart(session, "app.response.phonepe-payment-reference-missing"),
    };

    let Some((payment, attempt)) = attempt_of(&merchant_order_id).await? else {
        tracing::warn!(merchant_order_id = %merchant_order_id, "phonepe: a return for an unknown order");
        record(
            Source::Callback,
            None,
            None,
            &merchant_order_id,
            None,
            None,
            "unknown_order",
        )
        .await?;

        return to_cart(session, "app.response.invalid-transaction");
    };

    let landing = payment_flow::land(&payment, &attempt, Source::Callback).await?;
    let check_url = format!("{}?merchantOrderId={}", route!(callback)?, attempt.merchant_order_id);

    land(session, &payment, landing, check_url).await
}

fn to_cart(session: &Session, key: &str) -> laravel::Result<Response> {
    session.flash("error", lang::get(key));

    Ok(routes::redirect("shop.checkout.cart.index")?.into_response())
}
