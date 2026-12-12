//! When checkout offers PhonePe: off until enabled, never without credentials, never when the
//! admin panel switches it off, only for carts in INR, and with the credentials stores kept in
//! the admin panel. The core's placeholder credentials never count.

use laravel::testing::prelude::*;

use rusty_register::models::sales::{Order, OrderPayment};
use rusty_register::support::translator::trans;

use crate::fixture::OTHER_METHOD;
use crate::mock::{CLIENT_ID, CLIENT_SECRET, MERCHANT_ID, Mock};
use crate::support::{
    Shopper, counts, disabled, disabled_with_other_method, enabled, enabled_with_other_method, order_with, product,
    sell_in, sell_in_inr, set_admin_config, without_env_credentials,
};

async fn listed<'a>(app: &'a Application, currency: &str) -> laravel::Result<(Shopper<'a>, Vec<String>)> {
    sell_in(currency).await?;
    let product = product(app, "250.00").await?;
    let shopper = Shopper::new(app);
    let listed = shopper.prepare(&product, false).await?;

    Ok((shopper, listed))
}

/// The core ships no payment method: with PhonePe unavailable and no other payment plugin,
/// checkout lists nothing, refuses PhonePe and a method no plugin registers (such as the core's
/// former `cashondelivery`), and places no order.
async fn offers_nothing(app: &Application, currency: &str) -> laravel::Result<()> {
    let (shopper, listed) = listed(app, currency).await?;
    assert!(listed.is_empty(), "no payment plugin offers anything: {listed:?}");

    shopper.choose("phonepe").await.assert_status(403);
    shopper.choose("cashondelivery").await.assert_status(403);
    assert_no_order_placed(&shopper).await
}

/// Submitting the cart places nothing: no order, no PhonePe payment, no transaction.
async fn assert_no_order_placed(shopper: &Shopper<'_>) -> laravel::Result<()> {
    let submitted = shopper.submit_order().await?;
    submitted.assert_status(500);
    assert_eq!(
        submitted.json()["message"],
        trans("shop::app.checkout.cart.specify-payment-method", &[]).as_str()
    );
    assert_eq!(counts().await?, (0, 0, 0));

    Ok(())
}

#[laravel::test(app = disabled)]
async fn reports_can_name_payments_without_a_stored_title(_app: Application) -> laravel::Result<()> {
    let core = rusty_register::support::core::load().await?;
    assert_eq!(
        rusty_register::payment::display_title(&core, "phonepe", None),
        "PhonePe"
    );
    assert!(!rusty_register::payment::is_offline("phonepe"));
    Ok(())
}

#[laravel::test(app = disabled)]
async fn an_installed_plugin_offers_nothing_until_enabled(app: Application) -> laravel::Result<()> {
    let _phonepe = Mock::new().install();

    offers_nothing(&app, "INR").await
}

#[laravel::test(app = without_env_credentials)]
async fn an_enabled_plugin_without_credentials_offers_nothing(app: Application) -> laravel::Result<()> {
    let _phonepe = Mock::new().install();

    offers_nothing(&app, "INR").await
}

#[laravel::test(app = enabled)]
async fn the_admin_panel_can_switch_it_off(app: Application) -> laravel::Result<()> {
    let _phonepe = Mock::new().install();
    set_admin_config("active", "0").await?;

    offers_nothing(&app, "INR").await
}

#[laravel::test(app = enabled)]
async fn a_cart_in_another_currency_is_not_offered_phonepe(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();

    offers_nothing(&app, "USD").await?;
    assert!(phonepe.pay_requests().is_empty());

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_enabled_and_configured_plugin_is_listed_and_selectable(app: Application) -> laravel::Result<()> {
    let _phonepe = Mock::new().install();
    let (shopper, listed) = listed(&app, "INR").await?;
    assert_eq!(listed.iter().filter(|code| *code == "phonepe").count(), 1, "{listed:?}");

    let chosen = shopper.choose("phonepe").await;
    chosen.assert_ok();
    assert_eq!(chosen.json()["cart"]["payment_method"], "phonepe");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn the_listing_uses_the_admin_panels_title_or_the_plugins_defaults(app: Application) -> laravel::Result<()> {
    let _phonepe = Mock::new().install();
    sell_in_inr().await?;
    let product = product(&app, "250.00").await?;
    let shopper = Shopper::new(&app);
    shopper.prepare(&product, false).await?;

    let methods = shopper
        .post_json(
            &rusty_register::support::routes::url("shop.checkout.onepage.shipping_methods.store", vec![])?,
            serde_json::json!({ "shipping_method": "free_free" }),
        )
        .await;
    let listed = methods.json()["payment_methods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|method| method["method"] == "phonepe")
        .cloned()
        .expect("PhonePe is listed");
    assert_eq!(listed["method_title"], "PhonePe");
    assert_eq!(listed["sort"], 4);
    let image = listed["image"].as_str().unwrap().to_owned();
    let file = image.split('?').next().unwrap_or_default();
    assert!(file.ends_with("/vendor/phonepe/images/phonepe.png"), "{image}");

    let path = image.split_once("://").map_or(image.as_str(), |(_, rest)| rest);
    let path = &path[path.find('/').unwrap_or(0)..];
    app.get(path).await.assert_ok();

    set_admin_config("title", "UPI with PhonePe").await?;
    set_admin_config("sort", "2").await?;
    shopper.choose("phonepe").await.assert_ok();
    let methods = shopper
        .post_json(
            &rusty_register::support::routes::url("shop.checkout.onepage.shipping_methods.store", vec![])?,
            serde_json::json!({ "shipping_method": "free_free" }),
        )
        .await;
    let listed = methods.json()["payment_methods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|method| method["method"] == "phonepe")
        .cloned()
        .unwrap();
    assert_eq!(listed["method_title"], "UPI with PhonePe");
    assert_eq!(listed["sort"], 2);

    Ok(())
}

#[laravel::test(app = without_env_credentials)]
async fn credentials_a_store_saved_in_the_admin_panel_keep_working(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    set_admin_config("active", "1").await?;
    set_admin_config("client_id", CLIENT_ID).await?;
    set_admin_config("client_secret", CLIENT_SECRET).await?;
    set_admin_config("merchant_id", MERCHANT_ID).await?;
    set_admin_config("sandbox", "1").await?;
    sell_in_inr().await?;
    let product = product(&app, "99.99").await?;

    let (shopper, page, _, payment) = order_with(&app, &product, false).await?;
    assert_eq!(payment.merchant_id, MERCHANT_ID);
    shopper
        .get(&page)
        .await
        .assert_redirect_contains("https://mercury.phonepe.test/");
    assert_eq!(phonepe.tokens_issued(), 1);
    assert_eq!(phonepe.pay_requests()[0]["amount"], 9_999);

    Ok(())
}

#[laravel::test(app = enabled)]
async fn phonepe_switched_off_after_it_was_chosen_places_no_order(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let (shopper, listed) = listed(&app, "INR").await?;
    assert_eq!(listed, vec!["phonepe".to_owned()]);
    shopper.choose("phonepe").await.assert_ok();

    set_admin_config("active", "0").await?;

    assert_no_order_placed(&shopper).await?;
    assert!(phonepe.pay_requests().is_empty());
    assert_eq!(phonepe.tokens_issued(), 0);

    Ok(())
}

#[laravel::test(app = enabled_with_other_method)]
async fn phonepe_sits_beside_another_payment_plugin(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let (shopper, mut listed) = listed(&app, "INR").await?;
    listed.sort();
    assert_eq!(listed, vec!["phonepe".to_owned(), OTHER_METHOD.to_owned()]);

    // The other plugin's order is its own: PhonePe opens no payment and calls nothing.
    shopper.choose(OTHER_METHOD).await.assert_ok();
    let next = shopper.place_order().await?;
    assert!(next.contains("/checkout/onepage/success"), "{next}");
    let order = Order::query().first().await?.expect("the order is placed");
    let paid_with = OrderPayment::query()
        .filter(OrderPayment::order_id.eq(order.id))
        .first()
        .await?
        .expect("the order's payment");
    assert_eq!(paid_with.method, OTHER_METHOD);
    assert_eq!(counts().await?, (1, 0, 0));
    assert!(phonepe.pay_requests().is_empty());

    // And PhonePe still takes the next shopper's order.
    let product = product(&app, "120.00").await?;
    let (_, page, phonepe_order, payment) = order_with(&app, &product, false).await?;
    assert!(page.contains("/phonepe/pay/"), "{page}");
    assert_ne!(phonepe_order.id, order.id);
    assert_eq!(payment.amount, 12_000);
    assert_eq!(counts().await?, (2, 1, 0));

    Ok(())
}

#[laravel::test(app = disabled_with_other_method)]
async fn a_disabled_phonepe_leaves_the_other_payment_plugin_alone(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    let (shopper, listed) = listed(&app, "INR").await?;
    assert_eq!(listed, vec![OTHER_METHOD.to_owned()]);

    shopper.choose("phonepe").await.assert_status(403);
    shopper.choose(OTHER_METHOD).await.assert_ok();
    let next = shopper.place_order().await?;
    assert!(next.contains("/checkout/onepage/success"), "{next}");
    assert_eq!(counts().await?, (1, 0, 0));
    assert!(phonepe.pay_requests().is_empty());
    assert_eq!(phonepe.tokens_issued(), 0);

    Ok(())
}
