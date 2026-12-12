//! Orders paid with PhonePe through the storefront's checkout, from the cart and with buy now:
//! the core places the order once, the plugin opens PhonePe only on the payment page, and the
//! order is paid once PhonePe's status confirms it.

use laravel::testing::prelude::*;
use rusty_register::models::sales::{Order, OrderPayment};
use rusty_register::payment::gateways;
use rusty_register_phonepe::models::{AttemptStatus, PhonePePayment};

use crate::mock::{MERCHANT_ID, Mock};
use crate::support::{
    assert_settled, attempts_of, enabled, evidence, order_with, product, sell_in_inr, transactions_of, webhook,
    webhook_body,
};

#[laravel::test(app = enabled)]
async fn a_cart_is_paid_with_phonepe(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    sell_in_inr().await?;
    let product = product(&app, "123.45").await?;

    let (shopper, page, order, payment) = order_with(&app, &product, false).await?;

    // Placing the order opened nothing at PhonePe: the network waits for the payment page.
    assert!(page.contains("/phonepe/pay/"), "{page}");
    assert!(phonepe.pay_requests().is_empty());
    assert_eq!(phonepe.tokens_issued(), 0);
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PENDING_PAYMENT));
    assert_eq!(order.order_currency_code.as_deref(), Some("INR"));
    assert_eq!(payment.amount, 12_345, "₹123.45 in paise");
    assert_eq!(payment.currency, "INR");
    assert_eq!(payment.merchant_id, MERCHANT_ID);
    assert!(attempts_of(&payment).await?.is_empty());

    let to_phonepe = shopper.get(&page).await;
    to_phonepe.assert_redirect_contains("https://mercury.phonepe.test/transact/");

    let attempts = attempts_of(&payment).await?;
    assert_eq!(attempts.len(), 1);
    let attempt = &attempts[0];
    assert_eq!(attempt.state(), AttemptStatus::Pending);
    let sent = &phonepe.pay_requests()[0];
    assert_eq!(sent["merchantOrderId"], attempt.merchant_order_id.as_str());
    assert_eq!(sent["amount"], 12_345);
    assert_eq!(sent["metaInfo"]["udf1"], payment.reference.as_str());
    let return_url = sent["paymentFlow"]["merchantUrls"]["redirectUrl"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        return_url.ends_with(&format!(
            "/phonepe/callback?merchantOrderId={}",
            attempt.merchant_order_id
        )),
        "{return_url}"
    );
    assert_eq!(
        attempt.phonepe_order_id.as_deref(),
        Some(phonepe.order(&attempt.merchant_order_id).order_id.as_str())
    );

    // Opening the page again sends the shopper back to the same PhonePe order.
    shopper
        .get(&page)
        .await
        .assert_redirect_contains(attempt.redirect_url.as_deref().unwrap());
    assert_eq!(phonepe.pay_requests().len(), 1);

    let paid = phonepe.pay_order(&attempt.merchant_order_id);
    let back = shopper.get(&return_url).await;
    back.assert_redirect_contains("/checkout/onepage/success");
    let transaction_id = paid.transaction_id.unwrap();
    assert_settled(&order, &payment, &transaction_id).await?;

    let order_payment = OrderPayment::query()
        .filter(OrderPayment::order_id.eq(order.id))
        .first()
        .await?
        .unwrap();
    let additional = order_payment.additional.unwrap_or_default();
    assert_eq!(
        additional["phonePe_merchant_order_id"],
        attempt.merchant_order_id.as_str()
    );
    assert_eq!(additional["phonePe_transaction_id"], transaction_id.as_str());
    assert!(additional.get("phonePe_token").is_none());

    // PhonePe's webhook arriving after the return settles nothing more.
    webhook(
        &app,
        webhook_body(&attempt.merchant_order_id, "COMPLETED", MERCHANT_ID),
        None,
    )
    .await
    .assert_ok()
    .assert_json_path("status", "duplicate");
    assert_eq!(transactions_of(&order).await?.len(), 1);

    // The page of a paid order shows the confirmation, without asking PhonePe again.
    let requests = phonepe.pay_requests().len();
    shopper
        .get(&page)
        .await
        .assert_redirect_contains("/checkout/onepage/success");
    assert_eq!(phonepe.pay_requests().len(), requests);

    evidence("cart", &order, &payment).await
}

#[laravel::test(app = enabled)]
async fn a_buy_now_order_is_paid_with_phonepe(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    sell_in_inr().await?;
    let product = product(&app, "499.00").await?;

    let (shopper, page, order, payment) = order_with(&app, &product, true).await?;
    assert!(page.contains("buy_now="), "checkout keeps the buy now token: {page}");
    assert_eq!(payment.amount, 49_900);

    shopper
        .get(&page)
        .await
        .assert_redirect_contains("https://mercury.phonepe.test/");
    let attempt = attempts_of(&payment).await?.remove(0);

    let paid = phonepe.pay_order(&attempt.merchant_order_id);
    webhook(
        &app,
        webhook_body(&attempt.merchant_order_id, "COMPLETED", MERCHANT_ID),
        None,
    )
    .await
    .assert_ok()
    .assert_json_path("status", "settled");
    assert_settled(&order, &payment, &paid.transaction_id.unwrap()).await?;

    evidence("buy-now", &order, &payment).await
}

#[laravel::test(app = enabled)]
async fn the_same_order_always_gets_the_same_payment(app: Application) -> laravel::Result<()> {
    let _phonepe = Mock::new().install();
    sell_in_inr().await?;
    let product = product(&app, "10.00").await?;
    let (_, page, order, payment) = order_with(&app, &product, false).await?;

    let gateway = gateways::find("phonepe").expect("PhonePe is registered");
    let again = gateway.checkout_redirect(&order).await?;
    let once_more = gateway.checkout_redirect(&order).await?;

    assert_eq!(again, once_more);
    assert!(page.starts_with(&again), "{page} / {again}");
    assert_eq!(
        PhonePePayment::query()
            .filter(PhonePePayment::order_id.eq(payment.order_id))
            .count()
            .await?,
        1
    );

    Ok(())
}
