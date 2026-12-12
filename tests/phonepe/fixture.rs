//! Another payment plugin, for tests only: `test_offline`, a method paid outside the store (as
//! cash on delivery would be), registered by its own provider. It stands in for whatever else a
//! shop installs beside PhonePe, so that coexistence and orders of other methods can be tested
//! without depending on any real plugin. It is never part of the plugin itself.

use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use rusty_register::checkout::cart::Cart;
use rusty_register::models::sales::Order;
use rusty_register::payment::gateways::{self, Gateway, GatewayFuture, Listing};
use rusty_register::support::routes;
use serde_json::json;

/// The fixture method's code.
pub const OTHER_METHOD: &str = "test_offline";

pub struct OtherMethodProvider;

impl ServiceProvider for OtherMethodProvider {
    fn config(&self, _config: &mut Config, _env: &Env) {}

    fn register(&self, app: &mut Registrar) {
        gateways::register(app, Arc::new(OtherMethod));
    }

    async fn boot(&self, _app: &Container) -> laravel::Result<()> {
        rusty_register::support::core::config::set(
            &format!("payment_methods.{OTHER_METHOD}"),
            json!({ "title": "Pay offline (test)", "offline": true }),
        );

        Ok(())
    }
}

struct OtherMethod;

impl Gateway for OtherMethod {
    fn code(&self) -> &str {
        OTHER_METHOD
    }

    fn is_available<'a>(&'a self, cart: &'a Cart) -> GatewayFuture<'a, bool> {
        Box::pin(async move { Ok(cart.get_cart().await?.is_some()) })
    }

    fn listing(&self) -> GatewayFuture<'_, Listing> {
        Box::pin(async move {
            Ok(Listing {
                title: "Pay offline (test)".to_owned(),
                description: "A payment method of the tests.".to_owned(),
                image: String::new(),
                sort: 1,
            })
        })
    }

    /// Paid outside the store: the standard confirmation.
    fn checkout_redirect<'a>(&'a self, _order: &'a Order) -> GatewayFuture<'a, String> {
        Box::pin(async move { routes::url("shop.checkout.onepage.success", vec![]) })
    }
}
