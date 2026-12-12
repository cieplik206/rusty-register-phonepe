//! PhonePe's webhook: it only names an order. The plugin settles what PhonePe's own order status
//! confirms, for the merchant, the PhonePe order, the reference, the amount in paise and the
//! currency the plugin stored, once, however many times and however concurrently it arrives.

use laravel::model::update;
use laravel::testing::prelude::*;
use rusty_register::models::sales::{Order, OrderComment};
use rusty_register_phonepe::models::{AttemptStatus, PhonePeAttempt, PhonePePayment};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::mock::{MERCHANT_ID, Mock};
use crate::support::{
    Shopper, assert_settled, assert_unpaid, attempts_of, enabled, events_of, evidence, order_with, product,
    sell_in_inr, transactions_of, webhook, webhook_body, with_webhook_auth,
};

/// An order whose PhonePe order is open: the shopper was sent to PhonePe.
async fn opened<'a>(
    app: &'a Application,
    price: &str,
) -> laravel::Result<(Shopper<'a>, Order, PhonePePayment, PhonePeAttempt)> {
    sell_in_inr().await?;
    let product = product(app, price).await?;
    let (shopper, page, order, payment) = order_with(app, &product, false).await?;
    shopper
        .get(&page)
        .await
        .assert_redirect_contains("https://mercury.phonepe.test/");
    let attempt = attempts_of(&payment).await?.remove(0);

    Ok((shopper, order, payment, attempt))
}

async fn comments_of(order: &Order) -> laravel::Result<Vec<String>> {
    Ok(OrderComment::query()
        .filter(OrderComment::order_id.eq(order.id))
        .get()
        .await?
        .into_iter()
        .map(|comment| comment.comment)
        .collect())
}

#[laravel::test(app = enabled)]
async fn a_confirmed_payment_is_settled_once_however_often_phonepe_notifies(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let (_, order, payment, attempt) = opened(&app, "250.00").await?;
    let paid = phonepe.pay_order(&attempt.merchant_order_id);
    let body = webhook_body(&attempt.merchant_order_id, "COMPLETED", MERCHANT_ID);

    let (first, second) = tokio::join!(webhook(&app, body.clone(), None), webhook(&app, body.clone(), None));
    first.assert_ok();
    second.assert_ok();
    let outcomes = [first.json()["status"].clone(), second.json()["status"].clone()];
    assert!(outcomes.contains(&json!("settled")), "{outcomes:?}");
    assert!(outcomes.contains(&json!("duplicate")), "{outcomes:?}");

    webhook(&app, body, None)
        .await
        .assert_ok()
        .assert_json_path("status", "duplicate");

    assert_settled(&order, &payment, paid.transaction_id.as_deref().unwrap()).await?;
    let attempt = PhonePeAttempt::find_or_fail(attempt.id).await?;
    assert_eq!(attempt.state(), AttemptStatus::Completed);
    assert_eq!(attempt.transaction_id, paid.transaction_id);
    assert_eq!(attempt.payment_mode.as_deref(), Some("UPI_QR"));

    let outcomes: Vec<String> = events_of(&payment)
        .await?
        .into_iter()
        .filter(|event| event.source == "webhook")
        .map(|event| event.outcome)
        .collect();
    assert_eq!(
        outcomes.iter().filter(|outcome| *outcome == "settled").count(),
        1,
        "{outcomes:?}"
    );

    evidence("webhook-duplicates", &order, &payment).await
}

#[laravel::test(app = enabled)]
async fn a_webhook_saying_completed_settles_nothing_until_phonepe_confirms(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let (_, order, payment, attempt) = opened(&app, "250.00").await?;

    webhook(
        &app,
        webhook_body(&attempt.merchant_order_id, "COMPLETED", MERCHANT_ID),
        None,
    )
    .await
    .assert_ok()
    .assert_json_path("status", "pending");
    assert_unpaid(&order, &payment).await?;
    assert!(phonepe.status_requests() >= 1, "PhonePe was asked");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_webhook_of_another_merchant_is_refused(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let (_, order, payment, attempt) = opened(&app, "250.00").await?;
    phonepe.pay_order(&attempt.merchant_order_id);

    webhook(
        &app,
        webhook_body(&attempt.merchant_order_id, "COMPLETED", "OTHERMERCHANT"),
        None,
    )
    .await
    .assert_status(403);
    assert_unpaid(&order, &payment).await?;

    Ok(())
}

#[laravel::test(app = with_webhook_auth)]
async fn the_webhook_must_carry_the_dashboards_authorization_when_it_is_configured(
    app: Application,
) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let (_, order, payment, attempt) = opened(&app, "250.00").await?;
    let paid = phonepe.pay_order(&attempt.merchant_order_id);
    let body = webhook_body(&attempt.merchant_order_id, "COMPLETED", MERCHANT_ID);

    webhook(&app, body.clone(), None).await.assert_status(401);
    let wrong = hex::encode(Sha256::digest("hook-user:wrong"));
    webhook(&app, body.clone(), Some(&wrong)).await.assert_status(401);
    assert_unpaid(&order, &payment).await?;

    let right = hex::encode(Sha256::digest("hook-user:hook-password"));
    webhook(&app, body, Some(&right))
        .await
        .assert_ok()
        .assert_json_path("status", "settled");
    assert_settled(&order, &payment, &paid.transaction_id.unwrap()).await
}

#[laravel::test(app = enabled)]
async fn a_status_that_does_not_match_the_payment_settles_nothing(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let (_, order, payment, attempt) = opened(&app, "250.00").await?;
    let paid = phonepe.pay_order(&attempt.merchant_order_id);
    let truth = Mock::status_body(&paid);
    let body = webhook_body(&attempt.merchant_order_id, "COMPLETED", MERCHANT_ID);

    let tampered = [
        ("mismatch_amount", {
            let mut status = truth.clone();
            status["amount"] = json!(100);
            status["paymentDetails"][0]["amount"] = json!(100);
            status
        }),
        ("mismatch_order", {
            let mut status = truth.clone();
            status["orderId"] = json!("OMO999999");
            status
        }),
        ("mismatch_reference", {
            let mut status = truth.clone();
            status["metaInfo"]["udf1"] = json!("someone-elses-payment");
            status
        }),
        ("mismatch_currency", {
            let mut status = truth.clone();
            status["currency"] = json!("USD");
            status
        }),
        ("mismatch_transaction", {
            let mut status = truth.clone();
            status["paymentDetails"] = json!([]);
            status
        }),
    ];

    for (outcome, status) in tampered {
        phonepe.tamper_status(&attempt.merchant_order_id, status);
        webhook(&app, body.clone(), None)
            .await
            .assert_ok()
            .assert_json_path("status", outcome);
        assert_unpaid(&order, &payment).await?;
    }

    let comments = comments_of(&order).await?;
    assert!(
        comments.iter().any(|comment| comment.contains("mismatch_amount")),
        "{comments:?}"
    );

    Ok(())
}

#[laravel::test(app = enabled)]
async fn phonepe_unreachable_makes_it_notify_again(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let (_, order, payment, attempt) = opened(&app, "250.00").await?;
    let paid = phonepe.pay_order(&attempt.merchant_order_id);
    let body = webhook_body(&attempt.merchant_order_id, "COMPLETED", MERCHANT_ID);

    phonepe.status_down(true);
    webhook(&app, body.clone(), None).await.assert_status(503);
    assert_unpaid(&order, &payment).await?;

    phonepe.status_down(false);
    webhook(&app, body, None)
        .await
        .assert_ok()
        .assert_json_path("status", "settled");
    assert_settled(&order, &payment, &paid.transaction_id.unwrap()).await
}

#[laravel::test(app = enabled)]
async fn a_failed_payment_leaves_the_order_waiting(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let (_, order, payment, attempt) = opened(&app, "250.00").await?;
    phonepe.fail_order(&attempt.merchant_order_id);

    webhook(
        &app,
        webhook_body(&attempt.merchant_order_id, "FAILED", MERCHANT_ID),
        None,
    )
    .await
    .assert_ok()
    .assert_json_path("status", "failed");
    assert_unpaid(&order, &payment).await?;
    assert_eq!(
        PhonePeAttempt::find_or_fail(attempt.id).await?.state(),
        AttemptStatus::Failed
    );

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_unknown_or_malformed_webhook_settles_nothing(app: Application) -> laravel::Result<()> {
    let _phonepe = Mock::new().install();

    webhook(&app, webhook_body("PHONE_PE_1_LEGACY", "COMPLETED", MERCHANT_ID), None)
        .await
        .assert_ok()
        .assert_json_path("status", "ignored_unknown");

    app.post("/phonepe/webhook")
        .header("content-type", "application/json")
        .body("not json")
        .await
        .assert_status(400);

    webhook(
        &app,
        json!({ "event": "checkout.order.completed", "payload": {} }),
        None,
    )
    .await
    .assert_status(400);

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_payment_of_a_canceled_order_is_kept_to_reconcile(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let (_, order, payment, attempt) = opened(&app, "250.00").await?;
    let paid = phonepe.pay_order(&attempt.merchant_order_id);

    update!(Order::query().filter(Order::id.eq(order.id)) {
        status: Order::STATUS_CANCELED.to_owned(),
    })
    .await?;

    webhook(
        &app,
        webhook_body(&attempt.merchant_order_id, "COMPLETED", MERCHANT_ID),
        None,
    )
    .await
    .assert_ok()
    .assert_json_path("status", "reconcile");

    let payment = PhonePePayment::find_or_fail(payment.id).await?;
    assert_eq!(payment.state, PhonePePayment::RECONCILE);
    assert!(transactions_of(&order).await?.is_empty());
    let order = Order::find_or_fail(order.id).await?;
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_CANCELED));
    let comments = comments_of(&order).await?;
    assert!(
        comments
            .iter()
            .any(|comment| comment.contains(paid.transaction_id.as_deref().unwrap())),
        "{comments:?}"
    );

    Ok(())
}
