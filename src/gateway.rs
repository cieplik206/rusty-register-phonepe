//! `phonepe` in the storefront's payment gateway registry (`rusty_register::payment::gateways`).
//! Registered whenever the provider is; checkout lists it only while `PHONEPE_ENABLED` is on, the
//! admin panel has not switched it off, the credentials are set and the cart is in INR.

use std::sync::Arc;

use laravel::container::Registrar;
use rusty_register::checkout::cart::Cart;
use rusty_register::models::sales::Order;
use rusty_register::payment::gateways::{self, Gateway, GatewayFuture, Listing};

use crate::config::{CODE, CURRENCY, MINIMUM_AMOUNT, Settings};
use crate::{lang, money, payments};

pub fn register(app: &Registrar) {
    gateways::register(app, Arc::new(PhonePeGateway));
}

/// PhonePe as the core's checkout sees it.
pub struct PhonePeGateway;

impl Gateway for PhonePeGateway {
    fn code(&self) -> &str {
        CODE
    }

    fn is_available<'a>(&'a self, cart: &'a Cart) -> GatewayFuture<'a, bool> {
        Box::pin(async move {
            if !Settings::load(None, None).await?.is_offered() {
                return Ok(false);
            }

            let Some(model) = cart.get_cart().await? else {
                return Ok(false);
            };

            let in_inr = [&model.base_currency_code, &model.cart_currency_code]
                .iter()
                .all(|code| code.as_deref() == Some(CURRENCY));
            let amount = model.base_grand_total.as_ref().and_then(money::to_paise).unwrap_or(0);

            Ok(in_inr && amount >= MINIMUM_AMOUNT)
        })
    }

    fn listing(&self) -> GatewayFuture<'_, Listing> {
        Box::pin(async move {
            let settings = Settings::load(None, None).await?;

            let image = match &settings.image {
                Some(image) => laravel::storage::url(image).await?,
                None => laravel::url::vendor_asset("phonepe", "images/phonepe.png"),
            };

            Ok(Listing {
                title: settings.title.unwrap_or_else(|| lang::get("app.title")),
                description: settings.description.unwrap_or_else(|| lang::get("app.description")),
                image,
                sort: settings.sort,
            })
        })
    }

    /// The order's payment page: PhonePe is called there, outside the core's transaction.
    fn checkout_redirect<'a>(&'a self, order: &'a Order) -> GatewayFuture<'a, String> {
        Box::pin(async move { payments::open(order).await })
    }
}
