//! The life of an order's PhonePe payment: opened in the transaction in which checkout places the
//! order, attempted once or more on PhonePe, and settled once, whichever of the webhook, the
//! shopper's return or the payment page first learns from PhonePe's order status that an attempt
//! is paid.
//!
//! No request to PhonePe is made while a transaction is open. Every write that decides an outcome
//! runs under the lock of the payment row, taken before the attempt's and the order's, so
//! concurrent webhooks, returns and clicks line up. Nothing is settled from what a webhook or a
//! browser says: only PhonePe's order status, read with the merchant's own credentials and bound
//! to the attempt's PhonePe order, its reference, amount and currency.

use laravel::db;
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::time::Timestamp;
use rusty_register::http::handlers::gateways::{add_comment, invoice};
use rusty_register::models::core::Channel;
use rusty_register::models::sales::{Invoice, Order, OrderPayment, OrderTransaction};
use serde_json::{Value, json};

use crate::client::{ApiError, NewOrder, OrderStatus, PhonePe};
use crate::config::{CODE, CURRENCY, MINIMUM_AMOUNT, Settings};
use crate::http;
use crate::lang;
use crate::models::{AttemptStatus, PhonePeAttempt, PhonePeEvent, PhonePePayment};
use crate::money;

/// How long a request to open an order may stay out before it counts as unanswered.
const SENDING_GRACE_SECONDS: i64 = 90;

/// The order's PhonePe payment, opened in the transaction that places the order: its amount in
/// paise, the merchant it is paid to, and the order awaiting it. Returns the payment page, the
/// same for every call with the order. Talks to nobody.
pub async fn open(order: &Order) -> laravel::Result<String> {
    let order_key = order_key(order.id)?;

    let existing = PhonePePayment::query()
        .filter(PhonePePayment::order_id.eq(order_key))
        .first()
        .await?;

    let payment = match existing {
        Some(payment) => payment,
        None => {
            if order.order_currency_code.as_deref() != Some(CURRENCY)
                || order.base_currency_code.as_deref() != Some(CURRENCY)
            {
                return Err(laravel::Error::msg("PhonePe takes payments in INR only."));
            }

            let amount = order
                .base_grand_total
                .as_ref()
                .and_then(money::to_paise)
                .filter(|amount| *amount >= MINIMUM_AMOUNT)
                .ok_or_else(|| laravel::Error::msg("The order has no amount PhonePe can take."))?;

            if order.grand_total.as_ref().and_then(money::to_paise) != Some(amount) {
                return Err(laravel::Error::msg("The order's totals disagree."));
            }

            let channel_code = channel_code(order).await?;
            let settings = Settings::load(channel_code.as_deref(), None).await?;
            let credentials = settings
                .credentials
                .filter(|_| settings.enabled && settings.active)
                .ok_or_else(|| laravel::Error::msg("PhonePe is not configured."))?;

            let payment = create!(PhonePePayment {
                order_id: order_key,
                reference: laravel::str::uuid().simple().to_string(),
                channel_code: channel_code,
                merchant_id: credentials.merchant_id,
                amount: amount,
                currency: CURRENCY.to_owned(),
                state: PhonePePayment::AWAITING.to_owned(),
            })
            .await?;

            update!(Order::query().filter(Order::id.eq(order.id)) {
                status: Order::STATUS_PENDING_PAYMENT.to_owned(),
            })
            .await?;

            tracing::info!(
                order_id = order.id,
                payment = payment.id,
                amount,
                "phonepe: payment opened"
            );

            payment
        }
    };

    route!(http::payments::show, payment.reference.as_str())
}

/// Where the shopper goes next.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// On to PhonePe's payment page.
    PhonePe(String),
    /// A page of the plugin.
    Land(Landing),
}

/// Where the payment stands, as the shopper's pages show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Landing {
    Paid,
    /// PhonePe has not said yet whether the open attempt is paid; with the URL it can still be paid at.
    Waiting(Option<String>),
    /// The last attempt ended unpaid: the shopper may start the next one.
    Failed {
        next: i32,
    },
    /// The order was canceled.
    Canceled,
    /// PhonePe cannot be asked to open an order now.
    Unavailable,
}

/// Sends the shopper on: to the open attempt's PhonePe page, to a new attempt (the first one
/// when `number` is `None`, else the one the page offered), or to the page of where the payment
/// stands.
pub async fn proceed(payment: &PhonePePayment, number: Option<i32>) -> laravel::Result<Next> {
    if let Some(attempt) = latest_attempt(payment.id).await?
        && needs_status(&attempt)
    {
        refresh(&attempt, Source::Payment).await?;
    }

    let attempt = match claim(payment.id, number).await? {
        Claim::Done(next) => return Ok(next),
        Claim::Send(attempt) => attempt,
    };

    send(payment, &attempt).await
}

/// The page a shopper coming back from PhonePe lands on, after PhonePe's status is read.
pub async fn land(payment: &PhonePePayment, attempt: &PhonePeAttempt, source: Source) -> laravel::Result<Landing> {
    refresh(attempt, source).await?;

    let payment = PhonePePayment::find_or_fail(payment.id).await?;
    let attempt = PhonePeAttempt::find_or_fail(attempt.id).await?;
    let order = Order::find_or_fail(payment.order_key()).await?;
    let latest = latest_attempt(payment.id).await?;

    Ok(landing(&payment, &order, latest.as_ref().unwrap_or(&attempt)))
}

/// Where the payment stands, for an attempt the page shows.
pub fn landing(payment: &PhonePePayment, order: &Order, attempt: &PhonePeAttempt) -> Landing {
    if payment.state == PhonePePayment::PAID {
        return Landing::Paid;
    }

    if payment.state == PhonePePayment::RECONCILE || order.status.as_deref() == Some(Order::STATUS_CANCELED) {
        return Landing::Canceled;
    }

    match attempt.state() {
        AttemptStatus::Failed => Landing::Failed {
            next: attempt.number + 1,
        },
        AttemptStatus::Completed => Landing::Paid,
        AttemptStatus::Pending => Landing::Waiting(payable_url(attempt)),
        AttemptStatus::Sending | AttemptStatus::Uncertain => Landing::Waiting(None),
    }
}

enum Claim {
    Done(Next),
    Send(Box<PhonePeAttempt>),
}

/// Under the payment's lock: the open attempt, or a new attempt when there is none open and the
/// page offered the next number.
async fn claim(payment_id: i64, number: Option<i32>) -> laravel::Result<Claim> {
    db::transaction(async |_| {
        let payment = lock_payment(payment_id).await?;
        let order = Order::find_or_fail(payment.order_key()).await?;
        let latest = latest_attempt(payment.id).await?;

        if let Some(attempt) = &latest {
            let landing = landing(&payment, &order, attempt);

            match (&landing, attempt.state()) {
                (Landing::Waiting(Some(url)), _) => return Ok(Claim::Done(Next::PhonePe(url.clone()))),
                (Landing::Failed { next }, _) if number == Some(*next) => {}
                _ => return Ok(Claim::Done(Next::Land(landing))),
            }
        } else {
            match landing_without_attempt(&payment, &order) {
                Some(landing) => return Ok(Claim::Done(Next::Land(landing))),
                None if number.unwrap_or(1) != 1 => {
                    return Ok(Claim::Done(Next::Land(Landing::Failed { next: 1 })));
                }
                None => {}
            }
        }

        let settings = Settings::load(payment.channel_code.as_deref(), None).await?;
        let same_merchant = settings
            .credentials
            .as_ref()
            .is_some_and(|credentials| credentials.merchant_id == payment.merchant_id);

        if !settings.is_offered() || !same_merchant {
            return Ok(Claim::Done(Next::Land(Landing::Unavailable)));
        }

        let number = latest.as_ref().map_or(1, |attempt| attempt.number + 1);
        let attempt = create!(PhonePeAttempt {
            payment_id: payment.id,
            number: number,
            merchant_order_id: merchant_order_id(payment.order_id, number),
            phonepe_order_id: None::<String>,
            status: AttemptStatus::Sending.as_str().to_owned(),
            redirect_url: None::<String>,
            expire_at: None::<Timestamp>,
            transaction_id: None::<String>,
            payment_mode: None::<String>,
        })
        .await?;

        Ok(Claim::Send(Box::new(attempt)))
    })
    .await
}

fn landing_without_attempt(payment: &PhonePePayment, order: &Order) -> Option<Landing> {
    if payment.state == PhonePePayment::PAID {
        return Some(Landing::Paid);
    }

    if payment.state == PhonePePayment::RECONCILE || order.status.as_deref() == Some(Order::STATUS_CANCELED) {
        return Some(Landing::Canceled);
    }

    None
}

/// `RRPP{order}N{attempt}{random}`: unique, at most 63 characters of PhonePe's allowed set.
fn merchant_order_id(order_id: i32, number: i32) -> String {
    format!(
        "RRPP{order_id}N{number}{}",
        laravel::str::random(12).to_ascii_uppercase()
    )
    .chars()
    .filter(char::is_ascii_alphanumeric)
    .take(63)
    .collect()
}

/// Asks PhonePe to open the attempt's order, outside any transaction, and records the answer.
async fn send(payment: &PhonePePayment, attempt: &PhonePeAttempt) -> laravel::Result<Next> {
    let settings = Settings::load(payment.channel_code.as_deref(), None).await?;
    let order = Order::find_or_fail(payment.order_key()).await?;

    let answer = match PhonePe::new(&settings) {
        Ok(client) => {
            let request = NewOrder {
                merchant_order_id: attempt.merchant_order_id.clone(),
                amount: payment.amount,
                expire_after: settings.expire_after,
                message: lang::get_with("app.status.title", &[("order", &order.increment_id)]),
                redirect_url: callback_url(&attempt.merchant_order_id)?,
                reference: payment.reference.clone(),
                order_number: order.increment_id.clone(),
            };

            tracing::info!(
                order_id = order.id,
                attempt = attempt.id,
                merchant_order_id = %attempt.merchant_order_id,
                amount = payment.amount,
                "phonepe: opening a PhonePe order"
            );

            client.create_order(&request).await
        }
        Err(error) => Err(error),
    };

    let fallback_expiry = laravel::now().timestamp().as_second() + settings.expire_after;

    db::transaction(async |_| {
        let _payment = lock_payment(payment.id).await?;
        let mut attempt = lock_attempt(attempt.id).await?;

        if attempt.state() != AttemptStatus::Sending {
            // A status read meanwhile already decided the attempt.
            return Ok(());
        }

        match &answer {
            Ok(created) => {
                let expire_at = created
                    .expire_at
                    .and_then(|millis| Timestamp::from_millisecond(millis).ok())
                    .or_else(|| Timestamp::from_second(fallback_expiry).ok());

                update!(attempt {
                    status: AttemptStatus::Pending.as_str().to_owned(),
                    phonepe_order_id: Some(created.order_id.clone()),
                    redirect_url: Some(created.redirect_url.clone()),
                    expire_at: expire_at,
                })
                .await?;

                tracing::info!(attempt = attempt.id, phonepe_order_id = %created.order_id, state = %created.state, "phonepe: order opened");
            }
            Err(error) => {
                let status = match error {
                    ApiError::Uncertain(_) => AttemptStatus::Uncertain,
                    ApiError::Refused { .. } | ApiError::NotFound | ApiError::NotConfigured => AttemptStatus::Failed,
                };

                tracing::warn!(attempt = attempt.id, %error, "phonepe: the order was not opened");

                update!(attempt {
                    status: status.as_str().to_owned()
                })
                .await?;
            }
        }

        Ok(())
    })
    .await?;

    let outcome = match &answer {
        Ok(_) => "opened",
        Err(ApiError::Uncertain(_)) => "open_unknown",
        Err(_) => "open_refused",
    };
    record(
        Source::Payment,
        Some(payment.id),
        Some(attempt.id),
        &attempt.merchant_order_id,
        None,
        None,
        outcome,
    )
    .await?;

    let payment = PhonePePayment::find_or_fail(payment.id).await?;
    let attempt = PhonePeAttempt::find_or_fail(attempt.id).await?;

    Ok(match landing(&payment, &order, &attempt) {
        Landing::Waiting(Some(url)) => Next::PhonePe(url),
        Landing::Failed { .. } if answer.is_err() => Next::Land(Landing::Unavailable),
        landing => Next::Land(landing),
    })
}

/// The attempt's PhonePe page while it can still be paid there.
fn payable_url(attempt: &PhonePeAttempt) -> Option<String> {
    let open = attempt
        .expire_at
        .is_none_or(|expire_at| expire_at > laravel::now().timestamp());

    attempt.redirect_url.clone().filter(|_| open)
}

/// Whether PhonePe must be asked about the attempt before the shopper is sent anywhere: an open
/// order may have been paid or have failed since, and the shopper is never sent back to pay it
/// again, nor offered another attempt, before PhonePe says which.
fn needs_status(attempt: &PhonePeAttempt) -> bool {
    match attempt.state() {
        AttemptStatus::Uncertain | AttemptStatus::Pending => true,
        AttemptStatus::Sending => is_stale(attempt),
        AttemptStatus::Completed | AttemptStatus::Failed => false,
    }
}

fn is_stale(attempt: &PhonePeAttempt) -> bool {
    let since = attempt
        .updated_at
        .or(attempt.created_at)
        .map_or(0, |updated| updated.as_second());

    laravel::now().timestamp().as_second() - since > SENDING_GRACE_SECONDS
}

/// Where a webhook, a return or the payment page came from, for the event log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Webhook,
    Callback,
    Payment,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Webhook => "webhook",
            Self::Callback => "callback",
            Self::Payment => "payment",
        }
    }
}

/// What PhonePe's status of an attempt came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Paid now: invoiced, its transaction recorded and the order on to processing.
    Settled,
    /// Paid already by this attempt.
    Duplicate,
    /// Paid for an order canceled first: kept to reconcile.
    Reconcile,
    /// Another attempt paid the order first: this payment is left for a refund.
    SecondPayment,
    /// PhonePe still waits for the shopper.
    Pending,
    /// The attempt ended unpaid.
    Failed,
    /// The status does not belong to the attempt, or not in its amount or currency: nothing is
    /// settled.
    Mismatch(&'static str),
    /// PhonePe could not be asked.
    Unknown,
}

impl Outcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Settled => "settled",
            Self::Duplicate => "duplicate",
            Self::Reconcile => "reconcile",
            Self::SecondPayment => "second_payment",
            Self::Pending => "pending",
            Self::Failed => "failed",
            Self::Mismatch(reason) => reason,
            Self::Unknown => "status_unknown",
        }
    }
}

/// What a status says about the attempt of the payment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    Paid {
        transaction_id: String,
        payment_mode: Option<String>,
    },
    Pending,
    Failed,
    Mismatch(&'static str),
}

/// What the plugin stored about an attempt, which PhonePe's status must agree with.
#[derive(Clone, Copy, Debug)]
pub struct Expected<'a> {
    /// The PhonePe order the attempt opened, once PhonePe named it.
    pub phonepe_order_id: Option<&'a str>,
    pub reference: &'a str,
    pub amount: i64,
    pub currency: &'a str,
}

impl<'a> Expected<'a> {
    pub fn of(payment: &'a PhonePePayment, attempt: &'a PhonePeAttempt) -> Self {
        Self {
            phonepe_order_id: attempt.phonepe_order_id.as_deref(),
            reference: &payment.reference,
            amount: payment.amount,
            currency: &payment.currency,
        }
    }
}

/// Checks PhonePe's status against what the plugin stored: the PhonePe order the attempt opened,
/// the payment's reference, and for a completed order its amount in paise, its currency and the
/// transaction that paid it.
pub fn check(expected: Expected<'_>, status: &OrderStatus) -> Check {
    if let Some(bound) = expected.phonepe_order_id
        && status.order_id.as_deref() != Some(bound)
    {
        return Check::Mismatch("mismatch_order");
    }

    if status
        .udf1
        .as_deref()
        .is_some_and(|reference| reference != expected.reference)
    {
        return Check::Mismatch("mismatch_reference");
    }

    match status.state.as_str() {
        "COMPLETED" => {}
        "FAILED" => return Check::Failed,
        _ => return Check::Pending,
    }

    if expected.currency != CURRENCY || status.currency.as_deref().is_some_and(|currency| currency != CURRENCY) {
        return Check::Mismatch("mismatch_currency");
    }

    if status.amount != Some(expected.amount) {
        return Check::Mismatch("mismatch_amount");
    }

    let Some(detail) = status.completed_payment() else {
        return Check::Mismatch("mismatch_transaction");
    };

    if detail.amount.is_some_and(|amount| amount != expected.amount) {
        return Check::Mismatch("mismatch_amount");
    }

    Check::Paid {
        transaction_id: detail.transaction_id.clone().unwrap_or_default(),
        payment_mode: detail.payment_mode.clone(),
    }
}

/// Reads PhonePe's status of the attempt, outside any transaction, and applies it.
pub async fn refresh(attempt: &PhonePeAttempt, source: Source) -> laravel::Result<Outcome> {
    let payment = PhonePePayment::find_or_fail(attempt.payment_id).await?;
    let settings = Settings::load(payment.channel_code.as_deref(), None).await?;

    let status = match PhonePe::new(&settings) {
        Ok(client) => client.order_status(&attempt.merchant_order_id).await,
        Err(error) => Err(error),
    };

    let (outcome, state) = match status {
        Ok(status) => {
            let state = status.state.clone();
            (apply(&payment, attempt, &status).await?, Some(state))
        }
        Err(ApiError::NotFound) => (never_opened(attempt.id).await?, None),
        Err(error) => {
            tracing::warn!(attempt = attempt.id, %error, "phonepe: order status unavailable");
            (Outcome::Unknown, None)
        }
    };

    record(
        source,
        Some(payment.id),
        Some(attempt.id),
        &attempt.merchant_order_id,
        None,
        state.as_deref(),
        outcome.as_str(),
    )
    .await?;

    Ok(outcome)
}

/// PhonePe knows no order under an attempt whose request went unanswered: it was never opened,
/// so the shopper may start another one.
async fn never_opened(attempt_id: i64) -> laravel::Result<Outcome> {
    db::transaction(async |_| {
        let attempt = PhonePeAttempt::find_or_fail(attempt_id).await?;
        let _payment = lock_payment(attempt.payment_id).await?;
        let mut attempt = lock_attempt(attempt_id).await?;

        let unanswered = match attempt.state() {
            AttemptStatus::Uncertain => true,
            AttemptStatus::Sending => is_stale(&attempt),
            _ => false,
        };

        if !unanswered {
            return Ok(Outcome::Pending);
        }

        update!(attempt {
            status: AttemptStatus::Failed.as_str().to_owned()
        })
        .await?;

        Ok(Outcome::Failed)
    })
    .await
}

/// Applies a status under the payment's, the attempt's and the order's locks.
async fn apply(payment: &PhonePePayment, attempt: &PhonePeAttempt, status: &OrderStatus) -> laravel::Result<Outcome> {
    let outcome = db::transaction(async |_| {
        let payment = lock_payment(payment.id).await?;
        let mut attempt = lock_attempt(attempt.id).await?;

        match check(Expected::of(&payment, &attempt), status) {
            Check::Mismatch(reason) => Ok(Outcome::Mismatch(reason)),
            Check::Pending => {
                if matches!(attempt.state(), AttemptStatus::Sending | AttemptStatus::Uncertain) {
                    // PhonePe opened it though its answer was lost: bind it, and wait for it to end.
                    update!(attempt {
                        status: AttemptStatus::Pending.as_str().to_owned(),
                        phonepe_order_id: status.order_id.clone(),
                    })
                    .await?;
                }

                Ok(Outcome::Pending)
            }
            Check::Failed => {
                if attempt.state().is_open() {
                    update!(attempt {
                        status: AttemptStatus::Failed.as_str().to_owned(),
                        phonepe_order_id: attempt.phonepe_order_id.clone().or_else(|| status.order_id.clone()),
                    })
                    .await?;
                }

                Ok(if attempt.state() == AttemptStatus::Completed {
                    Outcome::Duplicate
                } else {
                    Outcome::Failed
                })
            }
            Check::Paid {
                transaction_id,
                payment_mode,
            } => settle(&payment, &mut attempt, status, &transaction_id, payment_mode).await,
        }
    })
    .await?;

    match &outcome {
        Outcome::Mismatch(reason) => {
            tracing::error!(
                attempt = attempt.id,
                reason,
                "phonepe: a status that does not match the payment"
            );

            if let Some(order) = Order::find(payment.order_key()).await? {
                add_comment(
                    &order,
                    &lang::get_with(
                        "app.comment.mismatch",
                        &[("merchant_order", &attempt.merchant_order_id), ("reason", reason)],
                    ),
                )
                .await?;
            }
        }
        Outcome::Settled => tracing::info!(attempt = attempt.id, amount = payment.amount, "phonepe: order paid"),
        _ => {}
    }

    Ok(outcome)
}

/// Marks the order paid by the confirmed attempt, once: the invoice of what is left to invoice,
/// the transaction of PhonePe's payment, and the order on to processing. Another attempt paying a
/// paid order, or a payment of a canceled order, is kept for staff instead.
async fn settle(
    payment: &PhonePePayment,
    attempt: &mut PhonePeAttempt,
    status: &OrderStatus,
    transaction_id: &str,
    payment_mode: Option<String>,
) -> laravel::Result<Outcome> {
    let order = Order::query()
        .filter(Order::id.eq(payment.order_key()))
        .lock_for_update()
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("The order of the PhonePe payment is gone."))?;

    if payment.paid_attempt_id == Some(attempt.id) {
        return Ok(Outcome::Duplicate);
    }

    if attempt.state() != AttemptStatus::Completed {
        update!(*attempt {
            status: AttemptStatus::Completed.as_str().to_owned(),
            phonepe_order_id: attempt.phonepe_order_id.clone().or_else(|| status.order_id.clone()),
            transaction_id: Some(transaction_id.to_owned()),
            payment_mode: payment_mode.clone(),
        })
        .await?;
    }

    let amount = money::format(payment.amount);

    if !payment.is_awaiting() {
        tracing::error!(
            order_id = order.id,
            attempt = attempt.id,
            "phonepe: another payment of a paid order"
        );
        add_comment(
            &order,
            &lang::get_with("app.comment.second-payment", &[("transaction", transaction_id)]),
        )
        .await?;

        return Ok(Outcome::SecondPayment);
    }

    let mut payment = payment.clone();

    if order.status.as_deref() == Some(Order::STATUS_CANCELED) {
        update!(payment {
            state: PhonePePayment::RECONCILE.to_owned(),
            paid_attempt_id: Some(attempt.id),
            paid_at: Some(laravel::now().timestamp()),
        })
        .await?;

        tracing::error!(
            order_id = order.id,
            attempt = attempt.id,
            "phonepe: a canceled order was paid"
        );
        add_comment(
            &order,
            &lang::get_with(
                "app.comment.canceled-paid",
                &[("amount", &amount), ("transaction", transaction_id)],
            ),
        )
        .await?;

        return Ok(Outcome::Reconcile);
    }

    let invoice = if order.can_invoice().await? {
        Some(invoice(&order).await?)
    } else {
        Invoice::query()
            .filter(Invoice::order_id.eq(order.id))
            .order_by(Invoice::id.desc())
            .first()
            .await?
    };

    let transaction = create!(OrderTransaction {
        transaction_id: transaction_id.to_owned(),
        status: Some("success".to_owned()),
        r#type: Some(CODE.to_owned()),
        payment_method: Some(CODE.to_owned()),
        amount: Some(money::from_paise(payment.amount)),
        data: Some(status.raw.clone()),
        invoice_id: invoice.as_ref().map_or(0, |invoice| invoice.id),
        order_id: order.id,
    })
    .await?;

    let order = Order::find_or_fail(order.id).await?;

    if matches!(
        order.status.as_deref(),
        Some(Order::STATUS_PENDING | Order::STATUS_PENDING_PAYMENT)
    ) {
        update!(Order::query().filter(Order::id.eq(order.id)) {
            status: Order::STATUS_PROCESSING.to_owned(),
        })
        .await?;
    }

    update!(payment {
        state: PhonePePayment::PAID.to_owned(),
        paid_attempt_id: Some(attempt.id),
        order_transaction_id: i32::try_from(transaction.id).ok(),
        invoice_id: invoice.as_ref().and_then(|invoice| i32::try_from(invoice.id).ok()),
        paid_at: Some(laravel::now().timestamp()),
    })
    .await?;

    keep_payment_details(&order, attempt, transaction_id).await?;

    add_comment(
        &order,
        &lang::get_with(
            "app.comment.paid",
            &[
                ("amount", &amount),
                ("order", attempt.phonepe_order_id.as_deref().unwrap_or_default()),
                ("transaction", transaction_id),
            ],
        ),
    )
    .await?;

    Ok(Outcome::Settled)
}

/// The order payment's `additional`, with the keys PhonePe orders placed before the plugin kept,
/// so staff and reports find them in the same place. The access token is never stored.
async fn keep_payment_details(order: &Order, attempt: &PhonePeAttempt, transaction_id: &str) -> laravel::Result<()> {
    let Some(order_payment) = OrderPayment::query()
        .filter(OrderPayment::order_id.eq(order.id))
        .first()
        .await?
    else {
        return Ok(());
    };

    let mut additional = match order_payment.additional.clone() {
        Some(Value::Object(additional)) => additional,
        _ => serde_json::Map::new(),
    };

    for (key, value) in [
        ("phonePe_merchant_order_id", json!(attempt.merchant_order_id)),
        ("phonePe_order_id", json!(attempt.phonepe_order_id)),
        ("phonePe_transaction_id", json!(transaction_id)),
        ("phonePe_status", json!("COMPLETED")),
    ] {
        additional.insert(key.to_owned(), value);
    }

    let mut order_payment = order_payment;
    update!(order_payment {
        additional: Some(Value::Object(additional))
    })
    .await?;

    Ok(())
}

/// The attempt a merchant order id names, with its payment.
pub async fn attempt_of(merchant_order_id: &str) -> laravel::Result<Option<(PhonePePayment, PhonePeAttempt)>> {
    let Some(attempt) = PhonePeAttempt::query()
        .filter(PhonePeAttempt::merchant_order_id.eq(merchant_order_id))
        .first()
        .await?
    else {
        return Ok(None);
    };

    let payment = PhonePePayment::find_or_fail(attempt.payment_id).await?;

    Ok(Some((payment, attempt)))
}

pub async fn latest_attempt(payment_id: i64) -> laravel::Result<Option<PhonePeAttempt>> {
    PhonePeAttempt::query()
        .filter(PhonePeAttempt::payment_id.eq(payment_id))
        .order_by(PhonePeAttempt::number.desc())
        .first()
        .await
}

/// Keeps what a webhook, a return or a status check came to.
pub async fn record(
    source: Source,
    payment_id: Option<i64>,
    attempt_id: Option<i64>,
    merchant_order_id: &str,
    event: Option<&str>,
    state: Option<&str>,
    outcome: &str,
) -> laravel::Result<()> {
    let clip = |text: &str, length: usize| text.chars().take(length).collect::<String>();

    create!(PhonePeEvent {
        payment_id: payment_id,
        attempt_id: attempt_id,
        source: source.as_str().to_owned(),
        merchant_order_id: Some(clip(merchant_order_id, 100)).filter(|id| !id.is_empty()),
        event: event.map(|event| clip(event, 64)),
        state: state.map(|state| clip(state, 32)),
        outcome: clip(outcome, 32),
    })
    .await?;

    Ok(())
}

/// The URL PhonePe sends the shopper back to: the route and query the core's PhonePe sent, so
/// the returns of attempts opened before the plugin keep working.
fn callback_url(merchant_order_id: &str) -> laravel::Result<String> {
    Ok(format!(
        "{}?merchantOrderId={merchant_order_id}",
        route!(http::returns::callback)?
    ))
}

async fn channel_code(order: &Order) -> laravel::Result<Option<String>> {
    Ok(match order.channel_id {
        Some(id) => Channel::find(id).await?.map(|channel| channel.code),
        None => None,
    })
}

async fn lock_payment(id: i64) -> laravel::Result<PhonePePayment> {
    PhonePePayment::query()
        .filter(PhonePePayment::id.eq(id))
        .lock_for_update()
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("The PhonePe payment is gone."))
}

async fn lock_attempt(id: i64) -> laravel::Result<PhonePeAttempt> {
    PhonePeAttempt::query()
        .filter(PhonePeAttempt::id.eq(id))
        .lock_for_update()
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("The PhonePe attempt is gone."))
}

fn order_key(id: u32) -> laravel::Result<i32> {
    i32::try_from(id).map_err(|_| laravel::Error::msg("The order id is out of range."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expected() -> Expected<'static> {
        Expected {
            phonepe_order_id: Some("OMO1"),
            reference: "ref",
            amount: 12_345,
            currency: "INR",
        }
    }

    fn status(body: Value) -> OrderStatus {
        OrderStatus::from_value(body).unwrap()
    }

    fn completed(amount: i64) -> Value {
        json!({
            "orderId": "OMO1",
            "state": "COMPLETED",
            "amount": amount,
            "metaInfo": { "udf1": "ref" },
            "paymentDetails": [{ "transactionId": "T1", "state": "COMPLETED", "amount": amount, "paymentMode": "UPI_QR" }],
        })
    }

    #[test]
    fn a_completed_status_of_the_attempt_in_its_amount_pays() {
        assert_eq!(
            check(expected(), &status(completed(12_345))),
            Check::Paid {
                transaction_id: "T1".into(),
                payment_mode: Some("UPI_QR".into())
            }
        );
    }

    #[test]
    fn anything_else_settles_nothing() {
        assert_eq!(
            check(expected(), &status(completed(12_344))),
            Check::Mismatch("mismatch_amount")
        );

        let mut other_order = completed(12_345);
        other_order["orderId"] = json!("OMO2");
        assert_eq!(
            check(expected(), &status(other_order)),
            Check::Mismatch("mismatch_order")
        );

        let mut other_reference = completed(12_345);
        other_reference["metaInfo"]["udf1"] = json!("other");
        assert_eq!(
            check(expected(), &status(other_reference)),
            Check::Mismatch("mismatch_reference")
        );

        let mut dollars = completed(12_345);
        dollars["currency"] = json!("USD");
        assert_eq!(
            check(expected(), &status(dollars)),
            Check::Mismatch("mismatch_currency")
        );

        let mut unpaid_detail = completed(12_345);
        unpaid_detail["paymentDetails"][0]["state"] = json!("FAILED");
        assert_eq!(
            check(expected(), &status(unpaid_detail)),
            Check::Mismatch("mismatch_transaction")
        );

        let mut pending = completed(12_345);
        pending["state"] = json!("PENDING");
        assert_eq!(check(expected(), &status(pending)), Check::Pending);

        let mut failed = completed(12_345);
        failed["state"] = json!("FAILED");
        assert_eq!(check(expected(), &status(failed)), Check::Failed);
    }

    #[test]
    fn merchant_order_ids_fit_phonepe() {
        let id = merchant_order_id(7, 3);

        assert!(id.starts_with("RRPP7N3"));
        assert!(id.len() <= 63);
        assert!(id.chars().all(|character| character.is_ascii_alphanumeric()));
        assert_ne!(id, merchant_order_id(7, 3));
    }
}
