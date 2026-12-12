//! Attempts after an unpaid one, answers lost on the way back, refusals, a payment confirmed
//! twice, and the database keeping one open attempt per payment.

use laravel::db;
use laravel::model::create;
use laravel::testing::prelude::*;
use rusty_register::models::sales::OrderComment;
use rusty_register_phonepe::models::{AttemptStatus, PhonePeAttempt};
use serde_json::json;

use crate::mock::{MERCHANT_ID, Mock};
use crate::support::{
    assert_settled, assert_unpaid, attempts_of, enabled, evidence, order_with, product, sell_in_inr, transactions_of,
    webhook, webhook_body,
};

#[laravel::test(app = enabled)]
async fn a_new_attempt_after_an_unpaid_one_pays_the_order(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    sell_in_inr().await?;
    let product = product(&app, "75.50").await?;
    let (shopper, page, order, payment) = order_with(&app, &product, false).await?;
    shopper.get(&page).await.assert_redirect();
    let first = attempts_of(&payment).await?.remove(0);
    phonepe.fail_order(&first.merchant_order_id);

    // A stale form (the first attempt again) or a number from nowhere opens nothing.
    for number in [1, 3] {
        shopper
            .post_form(&page, json!({ "attempt": number }))
            .await
            .assert_ok()
            .assert_see("data-phonepe-status=\"failed\"");
    }
    assert_eq!(phonepe.pay_requests().len(), 1);

    let retried = shopper.post_form(&page, json!({ "attempt": 2 })).await;
    retried.assert_redirect_contains("https://mercury.phonepe.test/");
    // The same form sent twice sends the shopper to the same second attempt.
    shopper
        .post_form(&page, json!({ "attempt": 2 }))
        .await
        .assert_redirect_contains("https://mercury.phonepe.test/");
    assert_eq!(phonepe.pay_requests().len(), 2);

    let attempts = attempts_of(&payment).await?;
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0].state(), AttemptStatus::Failed);
    let second = &attempts[1];
    assert_ne!(second.merchant_order_id, first.merchant_order_id);
    assert_eq!(phonepe.pay_requests()[1]["amount"], 7_550);

    let paid = phonepe.pay_order(&second.merchant_order_id);
    webhook(
        &app,
        webhook_body(&second.merchant_order_id, "COMPLETED", MERCHANT_ID),
        None,
    )
    .await
    .assert_ok()
    .assert_json_path("status", "settled");
    assert_settled(&order, &payment, &paid.transaction_id.unwrap()).await?;

    evidence("retry", &order, &payment).await
}

#[laravel::test(app = enabled)]
async fn a_lost_answer_is_never_followed_by_a_second_phonepe_order(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    sell_in_inr().await?;
    let product = product(&app, "250.00").await?;
    let (shopper, page, order, payment) = order_with(&app, &product, false).await?;

    phonepe.lose_next_answer();
    shopper
        .get(&page)
        .await
        .assert_ok()
        .assert_see("data-phonepe-status=\"waiting\"");
    let attempt = attempts_of(&payment).await?.remove(0);
    assert_eq!(attempt.state(), AttemptStatus::Uncertain);
    assert_eq!(phonepe.orders().len(), 1, "PhonePe opened it nonetheless");

    // Back on the page: PhonePe is asked about the lost order first, which is pending, so nothing
    // new is opened.
    shopper
        .get(&page)
        .await
        .assert_ok()
        .assert_see("data-phonepe-status=\"waiting\"");
    assert_eq!(phonepe.pay_requests().len(), 1);
    let attempt = PhonePeAttempt::find_or_fail(attempt.id).await?;
    assert_eq!(attempt.state(), AttemptStatus::Pending);
    assert_eq!(
        attempt.phonepe_order_id.as_deref(),
        Some(phonepe.order(&attempt.merchant_order_id).order_id.as_str())
    );
    assert_unpaid(&order, &payment).await?;

    // Paid on PhonePe all the same: the webhook settles it.
    let paid = phonepe.pay_order(&attempt.merchant_order_id);
    webhook(
        &app,
        webhook_body(&attempt.merchant_order_id, "COMPLETED", MERCHANT_ID),
        None,
    )
    .await
    .assert_ok()
    .assert_json_path("status", "settled");
    assert_settled(&order, &payment, &paid.transaction_id.unwrap()).await
}

#[laravel::test(app = enabled)]
async fn a_lost_request_phonepe_never_received_may_be_tried_again(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    sell_in_inr().await?;
    let product = product(&app, "250.00").await?;
    let (shopper, page, order, payment) = order_with(&app, &product, false).await?;

    phonepe.drop_next_request();
    shopper
        .get(&page)
        .await
        .assert_ok()
        .assert_see("data-phonepe-status=\"waiting\"");
    assert_eq!(attempts_of(&payment).await?[0].state(), AttemptStatus::Uncertain);
    assert!(phonepe.orders().is_empty());

    // PhonePe knows no such order: the attempt is over and the next one may start.
    shopper
        .get(&page)
        .await
        .assert_ok()
        .assert_see("name=\"attempt\" value=\"2\"");
    assert_eq!(attempts_of(&payment).await?[0].state(), AttemptStatus::Failed);
    assert_unpaid(&order, &payment).await?;

    shopper
        .post_form(&page, json!({ "attempt": 2 }))
        .await
        .assert_redirect_contains("https://mercury.phonepe.test/");
    assert_eq!(phonepe.orders().len(), 1);

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_refused_request_lets_the_shopper_try_again(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    sell_in_inr().await?;
    let product = product(&app, "250.00").await?;
    let (shopper, page, order, payment) = order_with(&app, &product, false).await?;

    phonepe.refuse_next(400);
    shopper
        .get(&page)
        .await
        .assert_ok()
        .assert_see("data-phonepe-status=\"unavailable\"");
    assert_eq!(attempts_of(&payment).await?[0].state(), AttemptStatus::Failed);
    assert_unpaid(&order, &payment).await?;

    shopper
        .get(&page)
        .await
        .assert_ok()
        .assert_see("name=\"attempt\" value=\"2\"");
    shopper
        .post_form(&page, json!({ "attempt": 2 }))
        .await
        .assert_redirect_contains("https://mercury.phonepe.test/");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_second_confirmed_payment_is_left_for_a_refund(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    sell_in_inr().await?;
    let product = product(&app, "250.00").await?;
    let (shopper, page, order, payment) = order_with(&app, &product, false).await?;
    shopper.get(&page).await.assert_redirect();
    let first = attempts_of(&payment).await?.remove(0);
    phonepe.fail_order(&first.merchant_order_id);
    shopper.get(&page).await.assert_ok();
    shopper
        .post_form(&page, json!({ "attempt": 2 }))
        .await
        .assert_redirect();
    let second = attempts_of(&payment).await?.remove(1);

    let paid = phonepe.pay_order(&second.merchant_order_id);
    webhook(
        &app,
        webhook_body(&second.merchant_order_id, "COMPLETED", MERCHANT_ID),
        None,
    )
    .await
    .assert_json_path("status", "settled");

    // PhonePe later confirms the first order too (a late bank confirmation).
    let late = phonepe.pay_order(&first.merchant_order_id);
    webhook(
        &app,
        webhook_body(&first.merchant_order_id, "COMPLETED", MERCHANT_ID),
        None,
    )
    .await
    .assert_ok()
    .assert_json_path("status", "second_payment");

    assert_settled(&order, &payment, &paid.transaction_id.unwrap()).await?;
    assert_eq!(transactions_of(&order).await?.len(), 1);
    let comments: Vec<String> = OrderComment::query()
        .filter(OrderComment::order_id.eq(order.id))
        .get()
        .await?
        .into_iter()
        .map(|comment| comment.comment)
        .collect();
    assert!(
        comments
            .iter()
            .any(|comment| comment.contains(late.transaction_id.as_deref().unwrap())),
        "{comments:?}"
    );

    Ok(())
}

#[laravel::test(app = enabled)]
async fn the_database_keeps_one_open_attempt_per_payment(app: Application) -> laravel::Result<()> {
    let _phonepe = Mock::new().install();
    sell_in_inr().await?;
    let product = product(&app, "250.00").await?;
    let (shopper, page, _, payment) = order_with(&app, &product, false).await?;
    shopper.get(&page).await.assert_redirect();
    let open = attempts_of(&payment).await?.remove(0);

    let second_open = db::transaction(async |_| {
        create!(PhonePeAttempt {
            payment_id: payment.id,
            number: 2,
            merchant_order_id: "RRPPDUPLICATE".to_owned(),
            status: "pending".to_owned(),
        })
        .await
    })
    .await;
    assert!(second_open.is_err(), "a second open attempt is refused");

    let same_id = db::transaction(async |_| {
        create!(PhonePeAttempt {
            payment_id: payment.id,
            number: 2,
            merchant_order_id: open.merchant_order_id.clone(),
            status: "failed".to_owned(),
        })
        .await
    })
    .await;
    assert!(same_id.is_err(), "a merchant order id is used once");

    let fine = db::transaction(async |_| {
        create!(PhonePeAttempt {
            payment_id: payment.id,
            number: 2,
            merchant_order_id: "RRPPANOTHER".to_owned(),
            status: "failed".to_owned(),
        })
        .await
    })
    .await;
    assert!(fine.is_ok(), "a closed attempt beside the open one is fine: {fine:?}");

    Ok(())
}
