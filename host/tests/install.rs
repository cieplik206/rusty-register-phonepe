//! The installed plugin in the host: off by default, then a simple product bought through the
//! storefront's checkout and PhonePe (a local stand-in), on the host's migrated PostgreSQL
//! database.

#[path = "../../tests/phonepe/fixture.rs"]
mod fixture;
#[path = "../../tests/phonepe/mock.rs"]
#[allow(dead_code)]
mod mock;
#[path = "../../tests/phonepe/support.rs"]
#[allow(dead_code)]
mod support;

use laravel::testing::prelude::*;
use rusty_register::models::sales::Order;
use rusty_register_phonepe::models::PhonePePayment;

use fixture::{OTHER_METHOD, OtherMethodProvider};
use mock::{MERCHANT_ID, Mock};
use support::{Shopper, attempts_of, counts, order_with, phonepe_envs, product, sell_in_inr, webhook, webhook_body};

fn host(envs: Vec<(String, String)>) -> Application {
    let database = std::env::var("TEST_DATABASE_URL").ok();

    host::configure()
        // The core ships no payment method; a shop's other payment plugin is played by the tests'
        // own `test_offline` method, never by a real plugin.
        .with_providers(|providers| {
            providers.add(OtherMethodProvider);
        })
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(database.iter().map(|url| ("DATABASE_URL", url.as_str())))
        .with_envs([
            ("APP_ENV", "testing"),
            ("APP_CURRENCY", "INR"),
            ("BCRYPT_ROUNDS", "4"),
            ("BROADCAST_CONNECTION", "discard"),
            ("CACHE_STORE", "memory"),
            ("FEATURE_STORE", "memory"),
            ("MAIL_MAILER", "log"),
            ("OTEL_SDK_DISABLED", "true"),
            ("QUEUE_CONNECTION", "sync"),
            ("SEARCH_ENGINE", "database"),
            ("SESSION_DRIVER", "memory"),
            ("SMS_SENDER", "log"),
            ("WORKFLOW_STORE", "memory"),
        ])
        .with_envs(envs)
        .refresh_database()
        .seed_once(rusty_register::seeders::bagisto)
        .create()
}

/// The host as installed: no `PHONEPE_*` settings at all.
fn installed() -> Application {
    host(Vec::new())
}

/// Enabled, with credentials, against the local stand-in.
fn enabled() -> Application {
    host(phonepe_envs(&[]))
}

#[laravel::test(app = installed)]
async fn the_installed_plugin_stays_out_of_checkout_until_enabled(app: Application) -> laravel::Result<()> {
    let _phonepe = Mock::new().install();
    app.assert_database_count("phonepe_payments", 0).await;
    sell_in_inr().await?;
    let product = product(&app, "199.00").await?;
    let shopper = Shopper::new(&app);

    let listed = shopper.prepare(&product, false).await?;
    assert_eq!(listed, vec![OTHER_METHOD.to_owned()], "only the other plugin's method");
    shopper.choose("phonepe").await.assert_status(403);
    // A method no installed plugin registers (the core's former cash on delivery) is refused too.
    shopper.choose("cashondelivery").await.assert_status(403);
    assert_eq!(counts().await?, (0, 0, 0));

    shopper.choose(OTHER_METHOD).await.assert_ok();
    let next = shopper.place_order().await?;
    assert!(next.contains("/checkout/onepage/success"), "{next}");
    assert_eq!(counts().await?, (1, 0, 0), "no PhonePe payment is opened");
    let order = Order::query().first().await?.expect("the order is placed");
    println!(
        "EVIDENCE scenario=host-disabled order=#{} status={}",
        order.increment_id,
        order.status.unwrap_or_default()
    );

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_simple_product_is_bought_with_phonepe(app: Application) -> laravel::Result<()> {
    let phonepe = Mock::new();
    let _fake = phonepe.install();
    sell_in_inr().await?;
    let product = product(&app, "199.00").await?;

    let (shopper, page, order, payment) = order_with(&app, &product, false).await?;
    assert!(phonepe.pay_requests().is_empty(), "placing the order calls nothing");
    shopper
        .get(&page)
        .await
        .assert_redirect_contains("https://mercury.phonepe.test/transact/");
    let attempt = attempts_of(&payment).await?.remove(0);
    assert_eq!(phonepe.pay_requests()[0]["amount"], 19_900);

    let paid = phonepe.pay_order(&attempt.merchant_order_id);
    webhook(&app, webhook_body(&attempt.merchant_order_id, "COMPLETED", MERCHANT_ID), None)
        .await
        .assert_ok()
        .assert_json_path("status", "settled");
    shopper
        .get(&format!("/phonepe/callback?merchantOrderId={}", attempt.merchant_order_id))
        .await
        .assert_redirect_contains("/checkout/onepage/success");

    let payment = PhonePePayment::find_or_fail(payment.id).await?;
    assert_eq!(payment.state, PhonePePayment::PAID);
    let order = Order::find_or_fail(order.id).await?;
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PROCESSING));
    support::assert_settled(&order, &payment, &paid.transaction_id.unwrap()).await?;
    support::evidence("host-purchase", &order, &payment).await?;

    Ok(())
}
