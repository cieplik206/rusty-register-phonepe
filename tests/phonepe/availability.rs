//! When checkout offers PhonePe: off until enabled, never without credentials, never when the
//! admin panel switches it off, only for carts in INR, and with the credentials stores kept in
//! the admin panel. The core's placeholder credentials never count.

use laravel::testing::prelude::*;

use crate::mock::{CLIENT_ID, CLIENT_SECRET, MERCHANT_ID, Mock};
use crate::support::{
    Shopper, disabled, enabled, order_with, product, sell_in, sell_in_inr, set_admin_config, without_env_credentials,
};

async fn listed<'a>(app: &'a Application, currency: &str) -> laravel::Result<(Shopper<'a>, Vec<String>)> {
    sell_in(currency).await?;
    let product = product(app, "250.00").await?;
    let shopper = Shopper::new(app);
    let listed = shopper.prepare(&product, false).await?;

    Ok((shopper, listed))
}

async fn offers_nothing(app: &Application, currency: &str) -> laravel::Result<()> {
    let (shopper, listed) = listed(app, currency).await?;
    assert!(!listed.contains(&"phonepe".to_owned()), "{listed:?}");
    assert!(!listed.is_empty(), "the core's methods stay: {listed:?}");

    shopper.choose("phonepe").await.assert_status(403);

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
