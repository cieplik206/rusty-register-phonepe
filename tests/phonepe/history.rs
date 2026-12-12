//! Orders the core's former built-in PhonePe method placed, as explicit historical data: the old
//! flow placed an order only once PhonePe confirmed it, under a `PHONE_PE_{cart}_{random}`
//! merchant order id kept in the order payment's `additional` data, with no row of this plugin.
//! A late webhook or return naming such an order changes nothing and calls nothing.

use laravel::model::update;
use laravel::testing::prelude::*;
use rusty_register::models::sales::{Order, OrderPayment, OrderTransaction};
use rusty_register::support::routes;
use rusty_register_phonepe::models::PhonePeEvent;
use serde_json::json;

use crate::fixture::OTHER_METHOD;
use crate::mock::{MERCHANT_ID, Mock};
use crate::support::{Shopper, counts, enabled_with_other_method, product, sell_in_inr, webhook, webhook_body};

const LEGACY_ID: &str = "PHONE_PE_7_K3M9Q2XZ";

/// A paid order of the former built-in method: placed through the tests' other method (the only
/// way to have the core place an order here), then given the payment, status and transaction the
/// old flow stored.
async fn legacy_order(app: &Application) -> laravel::Result<Order> {
    sell_in_inr().await?;
    let product = product(app, "310.00").await?;
    let shopper = Shopper::new(app);
    shopper.prepare(&product, false).await?;
    shopper.choose(OTHER_METHOD).await.assert_ok();
    shopper.place_order().await?;

    let mut order = Order::query().first().await?.expect("the order is placed");
    let mut payment = OrderPayment::query()
        .filter(OrderPayment::order_id.eq(order.id))
        .first()
        .await?
        .expect("the order's payment");
    update!(payment {
        method: "phonepe".to_owned(),
        method_title: Some("PhonePe".to_owned()),
        additional: Some(json!({
            "phonePe_merchant_order_id": LEGACY_ID,
            "phonePe_token": "legacy-token-not-real",
            "phonePe_status": "COMPLETED",
        })),
    })
    .await?;
    let order_id = order.id;
    let total = order.base_grand_total.clone();
    update!(order {
        status: Some(Order::STATUS_PROCESSING.to_owned())
    })
    .await?;
    laravel::model::create!(OrderTransaction {
        transaction_id: "OMO-LEGACY-1".to_owned(),
        status: Some("COMPLETED".to_owned()),
        r#type: Some("phonepe".to_owned()),
        payment_method: Some("phonepe".to_owned()),
        amount: total,
        data: Some(json!({ "state": "COMPLETED" })),
        invoice_id: 0,
        order_id,
    })
    .await?;

    Order::find_or_fail(order_id).await
}

async fn assert_unchanged(order: &Order) -> laravel::Result<()> {
    let now = Order::find_or_fail(order.id).await?;
    assert_eq!(now.status.as_deref(), Some(Order::STATUS_PROCESSING));
    assert_eq!(now.base_grand_total, order.base_grand_total);
    assert_eq!(counts().await?, (1, 0, 1), "no payment, order or transaction is added");

    let payment = OrderPayment::query()
        .filter(OrderPayment::order_id.eq(order.id))
        .first()
        .await?
        .expect("the order's payment");
    assert_eq!(payment.method, "phonepe");
    assert_eq!(payment.additional.unwrap()["phonePe_merchant_order_id"], LEGACY_ID);

    Ok(())
}

#[laravel::test(app = enabled_with_other_method)]
async fn a_late_webhook_for_an_order_of_the_former_method_changes_nothing(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let order = legacy_order(&app).await?;

    webhook(&app, webhook_body(LEGACY_ID, "COMPLETED", MERCHANT_ID), None)
        .await
        .assert_ok()
        .assert_json_path("status", "ignored_unknown");

    assert_unchanged(&order).await?;
    assert_eq!(phonepe.tokens_issued(), 0);
    assert_eq!(phonepe.status_requests(), 0);
    assert!(phonepe.pay_requests().is_empty());
    let events = PhonePeEvent::query()
        .filter(PhonePeEvent::merchant_order_id.eq(LEGACY_ID))
        .get()
        .await?;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].outcome, "unknown_order");
    assert_eq!(events[0].payment_id, None);

    Ok(())
}

#[laravel::test(app = enabled_with_other_method)]
async fn a_late_return_for_an_order_of_the_former_method_changes_nothing(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let order = legacy_order(&app).await?;
    let cart = routes::url("shop.checkout.cart.index", vec![])?;

    let shopper = Shopper::new(&app);
    let returned = shopper
        .get(&format!("/phonepe/callback?merchantOrderId={LEGACY_ID}"))
        .await;
    returned.assert_redirect_to(cart.as_str());
    returned.assert_session_present("error");

    assert_unchanged(&order).await?;
    assert_eq!(phonepe.tokens_issued(), 0);
    assert_eq!(phonepe.status_requests(), 0);

    Ok(())
}
