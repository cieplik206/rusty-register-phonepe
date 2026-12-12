//! The shopper back from PhonePe. Coming back settles nothing by itself: the page asks PhonePe for
//! the order's status, and the query the browser brings is never trusted.

use laravel::testing::prelude::*;
use rusty_register::support::routes;

use crate::mock::Mock;
use crate::support::{
    Shopper, assert_settled, assert_unpaid, attempts_of, enabled, events_of, order_with, product, sell_in_inr,
};

#[laravel::test(app = enabled)]
async fn coming_back_without_paying_settles_nothing(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    sell_in_inr().await?;
    let product = product(&app, "250.00").await?;
    let (shopper, page, order, payment) = order_with(&app, &product, false).await?;
    shopper.get(&page).await.assert_redirect();
    let attempt = attempts_of(&payment).await?.remove(0);

    // The return names the order and claims success; PhonePe says it is still pending.
    let back = shopper
        .get(&format!(
            "/phonepe/callback?merchantOrderId={}&code=PAYMENT_SUCCESS&state=COMPLETED",
            attempt.merchant_order_id
        ))
        .await;
    back.assert_ok()
        .assert_see("data-phonepe-status=\"waiting\"")
        .assert_see("data-phonepe-continue");
    assert_unpaid(&order, &payment).await?;

    // A POST return, as some flows send it, is treated alike.
    shopper
        .post_form(
            "/phonepe/callback",
            serde_json::json!({ "merchantOrderId": attempt.merchant_order_id, "code": "PAYMENT_SUCCESS" }),
        )
        .await
        .assert_ok()
        .assert_see("data-phonepe-status=\"waiting\"");
    assert_unpaid(&order, &payment).await?;

    // The core's cancel route lands on the same page.
    shopper
        .get(&format!(
            "/phonepe/cancel?merchantOrderId={}",
            attempt.merchant_order_id
        ))
        .await
        .assert_ok()
        .assert_see("data-phonepe-status=\"waiting\"");

    let paid = phonepe.pay_order(&attempt.merchant_order_id);
    shopper
        .get(&format!(
            "/phonepe/callback?merchantOrderId={}",
            attempt.merchant_order_id
        ))
        .await
        .assert_redirect_contains("/checkout/onepage/success");
    assert_settled(&order, &payment, &paid.transaction_id.unwrap()).await?;

    let sources: Vec<String> = events_of(&payment)
        .await?
        .into_iter()
        .map(|event| event.source)
        .collect();
    assert!(sources.contains(&"callback".to_owned()), "{sources:?}");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_failed_payment_offers_another_attempt(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    sell_in_inr().await?;
    let product = product(&app, "250.00").await?;
    let (shopper, page, order, payment) = order_with(&app, &product, false).await?;
    shopper.get(&page).await.assert_redirect();
    let attempt = attempts_of(&payment).await?.remove(0);
    phonepe.fail_order(&attempt.merchant_order_id);

    shopper
        .get(&format!(
            "/phonepe/callback?merchantOrderId={}",
            attempt.merchant_order_id
        ))
        .await
        .assert_ok()
        .assert_see("data-phonepe-status=\"failed\"")
        .assert_see("name=\"attempt\" value=\"2\"");
    assert_unpaid(&order, &payment).await?;

    // Opening the page again shows the same offer and opens nothing.
    shopper
        .get(&page)
        .await
        .assert_ok()
        .assert_see("data-phonepe-status=\"failed\"");
    assert_eq!(phonepe.pay_requests().len(), 1);

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_return_for_an_unknown_order_goes_to_the_cart(app: Application) -> laravel::Result<()> {
    let _phonepe = Mock::new().install();
    let shopper = Shopper::new(&app);
    let cart = routes::url("shop.checkout.cart.index", vec![])?;

    let unknown = shopper
        .get("/phonepe/callback?merchantOrderId=PHONE_PE_1_UNKNOWN")
        .await;
    unknown.assert_redirect_to(cart.as_str());
    unknown.assert_session_present("error");

    shopper.get("/phonepe/callback").await.assert_redirect_to(cart.as_str());
    shopper.get("/phonepe/redirect").await.assert_redirect_to(cart.as_str());

    Ok(())
}

#[laravel::test(app = enabled)]
async fn the_cores_redirect_route_brings_the_browser_back_to_its_payment(app: Application) -> laravel::Result<()> {
    let _phonepe = Mock::new().install();
    sell_in_inr().await?;
    let product = product(&app, "250.00").await?;
    let (shopper, page, _, _) = order_with(&app, &product, false).await?;
    shopper.get(&page).await.assert_redirect();

    let redirect = shopper.get("/phonepe/redirect").await;
    let location = redirect.header("location").unwrap_or_default().to_owned();
    assert!(
        page.starts_with(location.as_str()) || location.contains("/phonepe/pay/"),
        "{location}"
    );

    Ok(())
}
