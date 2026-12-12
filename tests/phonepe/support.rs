//! The storefront the tests shop in: the core and this plugin only, an INR channel, a simple
//! product created through the admin catalog, and a guest who checks out through the storefront's
//! API, as a browser would.

use std::sync::Mutex;

use laravel::Application;
use laravel::db::{self, col};
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use laravel::testing::{TestRequest, TestResponse};
use rusty_register::http::auth;
use rusty_register::models::core::{Channel, CoreConfig, Currency};
use rusty_register::models::product::Product;
use rusty_register::models::sales::{Invoice, Order, OrderTransaction};
use rusty_register::models::user::Admin;
use rusty_register::support::routes;
use rusty_register_phonepe::PhonePeServiceProvider;
use rusty_register_phonepe::models::{PhonePeAttempt, PhonePeEvent, PhonePePayment};
use serde_json::{Value, json};

use crate::fixture::OtherMethodProvider;
use crate::mock::{API, AUTH, CLIENT_ID, CLIENT_SECRET, MERCHANT_ID};

/// The settings of a storefront paying through the stand-in, with `envs` over them.
pub fn phonepe_envs(envs: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = vec![
        // `config('app.currency')`, the base currency carts and orders are kept in.
        ("APP_CURRENCY".into(), "INR".into()),
        ("PHONEPE_ENABLED".into(), "true".into()),
        ("PHONEPE_SANDBOX".into(), "true".into()),
        ("PHONEPE_API_URL".into(), API.into()),
        ("PHONEPE_AUTH_URL".into(), AUTH.into()),
        ("PHONEPE_CLIENT_ID".into(), CLIENT_ID.into()),
        ("PHONEPE_CLIENT_SECRET".into(), CLIENT_SECRET.into()),
        ("PHONEPE_MERCHANT_ID".into(), MERCHANT_ID.into()),
    ];

    for (name, value) in envs {
        all.retain(|(existing, _)| existing != name);
        all.push(((*name).into(), (*value).into()));
    }

    all
}

fn storefront(envs: &[(&str, &str)]) -> Application {
    rusty_register::testing::configure()
        .with_providers(|providers| {
            providers.add(PhonePeServiceProvider);
        })
        .with_envs(phonepe_envs(envs))
        .create()
}

/// The storefront with another payment plugin installed beside PhonePe: the tests' own
/// `test_offline` method (`fixture`).
fn storefront_with_other_method(envs: &[(&str, &str)]) -> Application {
    rusty_register::testing::configure()
        .with_providers(|providers| {
            providers.add(PhonePeServiceProvider);
            providers.add(OtherMethodProvider);
        })
        .with_envs(phonepe_envs(envs))
        .create()
}

/// Enabled, beside another payment plugin.
pub fn enabled_with_other_method() -> Application {
    storefront_with_other_method(&[])
}

/// Installed but not enabled, beside another payment plugin.
pub fn disabled_with_other_method() -> Application {
    storefront_with_other_method(&[("PHONEPE_ENABLED", "")])
}

/// Enabled, configured from the environment.
pub fn enabled() -> Application {
    storefront(&[])
}

/// Installed, not enabled.
pub fn disabled() -> Application {
    storefront(&[("PHONEPE_ENABLED", "")])
}

/// Enabled, with no credentials in the environment (the admin panel may hold them).
pub fn without_env_credentials() -> Application {
    storefront(&[
        ("PHONEPE_CLIENT_ID", ""),
        ("PHONEPE_CLIENT_SECRET", ""),
        ("PHONEPE_MERCHANT_ID", ""),
    ])
}

/// Enabled, with the webhook's username and password set.
pub fn with_webhook_auth() -> Application {
    storefront(&[
        ("PHONEPE_WEBHOOK_USERNAME", "hook-user"),
        ("PHONEPE_WEBHOOK_PASSWORD", "hook-password"),
    ])
}

/// A value saved in the admin panel's configuration, for the default channel.
pub async fn set_admin_config(field: &str, value: &str) -> laravel::Result<()> {
    create!(CoreConfig {
        code: format!("sales.payment_methods.phonepe.{field}"),
        value: value.to_owned(),
        channel_code: Some("default".to_owned()),
        locale_code: None::<String>,
    })
    .await?;

    Ok(())
}

/// The default channel sells in `code`, its only currency.
pub async fn sell_in(code: &str) -> laravel::Result<()> {
    let currency = match Currency::query().filter(Currency::code.eq(code)).first().await? {
        Some(currency) => currency,
        None => {
            create!(Currency {
                code: code.to_owned(),
                name: format!("{code} currency"),
                symbol: Some(if code == "INR" { "₹" } else { "¤" }.to_owned()),
                currency_position: None,
            })
            .await?
        }
    };

    let mut channel = Channel::query()
        .filter(Channel::code.eq("default"))
        .first()
        .await?
        .expect("the default channel");
    let channel_id = channel.id;
    update!(channel {
        base_currency_id: currency.id
    })
    .await?;

    db::table("channel_currencies")
        .filter(col("channel_id").eq(channel_id))
        .delete()
        .await?;
    db::table("channel_currencies")
        .insert(
            db::Values::new()
                .set("channel_id", channel_id)
                .set("currency_id", currency.id),
        )
        .await?;

    Ok(())
}

pub async fn sell_in_inr() -> laravel::Result<()> {
    sell_in("INR").await
}

/// A simple product, priced in the channel's currency, created and filled in by an admin through
/// the catalog's endpoints, with stock in the default inventory source.
pub async fn product(app: &Application, price: &str) -> laravel::Result<Product> {
    let admin = Admin::factory().create().await?;
    let session = json!({ auth::admin::SESSION_KEY: admin.id });
    let sku = format!("phonepe-test-{}", laravel::str::uuid().simple());

    app.post(routes::url("admin.catalog.products.store", vec![])?)
        .with_session(session.clone())
        .header("accept", "application/json")
        .json(json!({ "type": "simple", "attribute_family_id": 1, "sku": sku }))
        .await
        .assert_successful();

    let product = Product::query()
        .filter(Product::sku.eq(sku.as_str()))
        .first()
        .await?
        .expect("the product is created");

    app.put(routes::url("admin.catalog.products.update", vec![product.id.into()])?)
        .with_session(session)
        .json(json!({
            "sku": sku,
            "url_key": sku,
            "name": "PhonePe test product",
            "short_description": "A product for PhonePe tests.",
            "description": "A product for PhonePe tests.",
            "price": price,
            "weight": 1,
            "channel": "default",
            "locale": "en",
            "status": 1,
            "visible_individually": 1,
            "new": 0,
            "featured": 0,
            "guest_checkout": 1,
            "inventories": { "1": 100 },
        }))
        .await
        .assert_redirect();

    Ok(product)
}

/// A guest shopping in one browser session.
pub struct Shopper<'a> {
    app: &'a Application,
    session: Mutex<Option<String>>,
    /// The buy now token of the cart being checked out, when it is a buy now cart.
    buy_now: Mutex<Option<String>>,
}

impl<'a> Shopper<'a> {
    pub fn new(app: &'a Application) -> Self {
        Self {
            app,
            session: Mutex::new(None),
            buy_now: Mutex::new(None),
        }
    }

    fn cookie_name(&self) -> String {
        self.app.config().session.cookie.clone()
    }

    fn keep(&self, response: TestResponse) -> TestResponse {
        if let Some(session) = response.cookie(&self.cookie_name()) {
            *self.session.lock().unwrap() = Some(session);
        }
        response
    }

    fn with_session(&self, request: TestRequest) -> TestRequest {
        match self.session.lock().unwrap().clone() {
            Some(session) => request.cookie(&self.cookie_name(), session),
            None => request,
        }
    }

    fn with_buy_now(&self, mut body: Value) -> Value {
        if let Some(token) = self.buy_now.lock().unwrap().clone() {
            body["buy_now"] = json!(token);
        }
        body
    }

    pub async fn get(&self, url: &str) -> TestResponse {
        let request = self.with_session(self.app.get(url));
        self.keep(request.await)
    }

    pub async fn post_json(&self, url: &str, body: Value) -> TestResponse {
        let body = self.with_buy_now(body);
        let request = self.with_session(self.app.post(url).header("accept", "application/json").json(body));
        self.keep(request.await)
    }

    pub async fn post_form(&self, url: &str, body: Value) -> TestResponse {
        let request = self.with_session(self.app.post(url).form(body));
        self.keep(request.await)
    }

    /// The product in the cart (or bought now), the address and free shipping. Returns the codes
    /// checkout lists for payment.
    pub async fn prepare(&self, product: &Product, buy_now: bool) -> laravel::Result<Vec<String>> {
        let added = self
            .post_json(
                &routes::url("shop.api.checkout.cart.store", vec![])?,
                json!({ "product_id": product.id, "quantity": 1, "is_buy_now": i32::from(buy_now) }),
            )
            .await;
        added.assert_ok();

        if buy_now {
            let redirect = added.json()["redirect"].as_str().unwrap_or_default().to_owned();
            let token = redirect
                .split_once("buy_now=")
                .map(|(_, token)| routes::urldecode(token))
                .expect("a buy now cart comes with its token");
            *self.buy_now.lock().unwrap() = Some(token);
        }

        let address = json!({
            "first_name": "Asha",
            "last_name": "Tester",
            "email": "shopper@example.test",
            "address": ["1 Test Road"],
            "city": "Mumbai",
            "postcode": "400001",
            "phone": "9800000000",
            "country": "IN",
            "state": "MH",
        });
        let mut billing = address.clone();
        billing["use_for_shipping"] = json!(true);

        self.post_json(
            &routes::url("shop.checkout.onepage.addresses.store", vec![])?,
            json!({ "billing": billing, "shipping": address }),
        )
        .await
        .assert_ok();

        let methods = self
            .post_json(
                &routes::url("shop.checkout.onepage.shipping_methods.store", vec![])?,
                json!({ "shipping_method": "free_free" }),
            )
            .await;
        methods.assert_ok();

        Ok(methods.json()["payment_methods"]
            .as_array()
            .map(|methods| {
                methods
                    .iter()
                    .filter_map(|method| method["method"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// The listed methods, as `prepare` returned them, entries included.
    pub async fn choose(&self, method: &str) -> TestResponse {
        let url = routes::url("shop.checkout.onepage.payment_methods.store", vec![]).unwrap();
        self.post_json(&url, json!({ "payment": { "method": method } })).await
    }

    /// Submits the order, whatever checkout answers.
    pub async fn submit_order(&self) -> laravel::Result<TestResponse> {
        Ok(self
            .post_json(&routes::url("shop.checkout.onepage.orders.store", vec![])?, json!({}))
            .await)
    }

    /// Places the order; returns where checkout sends the shopper.
    pub async fn place_order(&self) -> laravel::Result<String> {
        let response = self.submit_order().await?;
        response.assert_ok();

        Ok(response.json()["data"]["redirect_url"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }
}

/// A guest's order placed with PhonePe; the payment page checkout sent them to.
pub async fn order_with<'a>(
    app: &'a Application,
    product: &Product,
    buy_now: bool,
) -> laravel::Result<(Shopper<'a>, String, Order, PhonePePayment)> {
    let shopper = Shopper::new(app);
    let listed = shopper.prepare(product, buy_now).await?;
    assert!(listed.contains(&"phonepe".to_owned()), "{listed:?}");
    shopper.choose("phonepe").await.assert_ok();
    let page = shopper.place_order().await?;
    let (order, payment) = order_of(&page).await?;

    Ok((shopper, page, order, payment))
}

/// The order checkout placed for the payment page, and its PhonePe payment.
pub async fn order_of(page_url: &str) -> laravel::Result<(Order, PhonePePayment)> {
    let path = page_url.split('?').next().unwrap_or_default();
    let reference = path.rsplit('/').next().unwrap_or_default();
    let payment = PhonePePayment::query()
        .filter(PhonePePayment::reference.eq(reference))
        .first()
        .await?
        .expect("checkout opened a PhonePe payment");
    let order = Order::find_or_fail(payment.order_key()).await?;

    Ok((order, payment))
}

/// How many orders, PhonePe payments and order transactions the database holds.
pub async fn counts() -> laravel::Result<(u64, u64, u64)> {
    Ok((
        db::table("orders").count().await?,
        db::table("phonepe_payments").count().await?,
        db::table("order_transactions").count().await?,
    ))
}

pub async fn attempts_of(payment: &PhonePePayment) -> laravel::Result<Vec<PhonePeAttempt>> {
    PhonePeAttempt::query()
        .filter(PhonePeAttempt::payment_id.eq(payment.id))
        .order_by(PhonePeAttempt::number)
        .get()
        .await
}

pub async fn transactions_of(order: &Order) -> laravel::Result<Vec<OrderTransaction>> {
    OrderTransaction::query()
        .filter(OrderTransaction::order_id.eq(order.id))
        .get()
        .await
}

pub async fn invoices_of(order: &Order) -> laravel::Result<Vec<Invoice>> {
    Invoice::query().filter(Invoice::order_id.eq(order.id)).get().await
}

pub async fn events_of(payment: &PhonePePayment) -> laravel::Result<Vec<PhonePeEvent>> {
    PhonePeEvent::query()
        .filter(PhonePeEvent::payment_id.eq(payment.id))
        .order_by(PhonePeEvent::id)
        .get()
        .await
}

/// A PhonePe webhook for the order, as PhonePe would send it.
pub fn webhook_body(merchant_order_id: &str, state: &str, merchant_id: &str) -> Value {
    json!({
        "event": if state == "FAILED" { "checkout.order.failed" } else { "checkout.order.completed" },
        "payload": {
            "merchantId": merchant_id,
            "merchantOrderId": merchant_order_id,
            "orderId": "OMO-WEBHOOK",
            "state": state,
            "amount": 1,
            "paymentDetails": [],
        },
    })
}

pub async fn webhook(app: &Application, body: Value, authorization: Option<&str>) -> TestResponse {
    let mut request = app
        .post("/phonepe/webhook")
        .header("content-type", "application/json")
        .body(body.to_string());

    if let Some(authorization) = authorization {
        request = request.header("authorization", authorization);
    }

    request.await
}

/// The order paid once: one invoice, one transaction of PhonePe's payment, the order processing.
pub async fn assert_settled(order: &Order, payment: &PhonePePayment, transaction_id: &str) -> laravel::Result<()> {
    let order = Order::find_or_fail(order.id).await?;
    let payment = PhonePePayment::find_or_fail(payment.id).await?;
    let transactions = transactions_of(&order).await?;
    let invoices = invoices_of(&order).await?;

    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PROCESSING));
    assert_eq!(payment.state, PhonePePayment::PAID);
    assert_eq!(transactions.len(), 1, "one transaction: {transactions:?}");
    assert_eq!(transactions[0].transaction_id, transaction_id);
    assert_eq!(transactions[0].r#type.as_deref(), Some("phonepe"));
    assert_eq!(transactions[0].payment_method.as_deref(), Some("phonepe"));
    assert_eq!(transactions[0].amount, order.base_grand_total);
    assert_eq!(invoices.len(), 1, "one invoice");
    assert_eq!(transactions[0].invoice_id, invoices[0].id);
    assert_eq!(payment.order_transaction_id, i32::try_from(transactions[0].id).ok());
    assert_eq!(payment.invoice_id, i32::try_from(invoices[0].id).ok());

    let raw = transactions[0].data.clone().unwrap_or_default().to_string();
    assert!(
        !raw.contains("access") && !raw.contains("token"),
        "no token is stored: {raw}"
    );

    Ok(())
}

/// Nothing was settled: the order still waits for its money.
pub async fn assert_unpaid(order: &Order, payment: &PhonePePayment) -> laravel::Result<()> {
    let order = Order::find_or_fail(order.id).await?;
    let payment = PhonePePayment::find_or_fail(payment.id).await?;

    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PENDING_PAYMENT));
    assert_eq!(payment.state, PhonePePayment::AWAITING);
    assert!(transactions_of(&order).await?.is_empty());
    assert!(invoices_of(&order).await?.is_empty());

    Ok(())
}

/// The evidence of a scenario, printed for the report.
pub async fn evidence(scenario: &str, order: &Order, payment: &PhonePePayment) -> laravel::Result<()> {
    let order = Order::find_or_fail(order.id).await?;
    let payment = PhonePePayment::find_or_fail(payment.id).await?;
    let attempts = attempts_of(&payment).await?;
    let transactions = transactions_of(&order).await?;
    let invoices = invoices_of(&order).await?;

    println!(
        "EVIDENCE scenario={scenario} order=#{} order_status={} grand_total={} {} paise={} payment_state={} attempts={:?} transactions={:?} invoices={}",
        order.increment_id,
        order.status.unwrap_or_default(),
        order
            .base_grand_total
            .map(|total| total.to_string())
            .unwrap_or_default(),
        payment.currency,
        payment.amount,
        payment.state,
        attempts
            .iter()
            .map(|attempt| format!("#{}:{}:{}", attempt.number, attempt.merchant_order_id, attempt.status))
            .collect::<Vec<_>>(),
        transactions
            .iter()
            .map(|transaction| transaction.transaction_id.clone())
            .collect::<Vec<_>>(),
        invoices.len(),
    );

    Ok(())
}
