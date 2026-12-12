//! `/phonepe/pay/{reference}`: where checkout sends the shopper once the order is placed. The
//! first visit opens a PhonePe order and sends the shopper to it; later visits send them back to
//! the open one, or show where the payment stands. A new attempt after an unpaid one starts only
//! from the page's form, with the attempt number the page offered.

use laravel::prelude::*;

use super::{PENDING_KEY, payment_of, respond};
use crate::payments::{Landing, Next, proceed};

pub async fn show(Params(reference): Params<String>, session: Session) -> laravel::Result<Response> {
    let payment = payment_of(&reference).await?;
    session.put(PENDING_KEY, reference.as_str());

    let next = match proceed(&payment, None).await {
        Ok(next) => next,
        Err(error) => {
            tracing::error!(payment = payment.id, %error, "phonepe: opening the payment failed");
            Next::Land(Landing::Unavailable)
        }
    };

    respond(&session, &payment, next, route!(show, reference.as_str())?).await
}

#[laravel::input]
#[validate(anyone)]
pub struct Retry {
    #[validate(required)]
    pub attempt: i32,
}

pub async fn store(
    Params(reference): Params<String>,
    session: Session,
    Valid(input): Valid<Retry>,
) -> laravel::Result<Response> {
    let payment = payment_of(&reference).await?;

    let next = match proceed(&payment, Some(input.attempt)).await {
        Ok(next) => next,
        Err(error) => {
            tracing::error!(payment = payment.id, %error, "phonepe: retrying the payment failed");
            Next::Land(Landing::Unavailable)
        }
    };

    respond(&session, &payment, next, route!(show, reference.as_str())?).await
}
