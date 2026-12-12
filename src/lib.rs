#![recursion_limit = "256"]

//! PhonePe Standard Checkout (v2) for Rusty Register: the `phonepe` payment method, in INR, its
//! payment pages, the shopper's return and PhonePe's webhook, settled only against the order
//! status PhonePe confirms. Off until `PHONEPE_ENABLED` is set.
//!
//! ```no_run
//! # use laravel::Application;
//! Application::configure().with_providers(|providers| {
//!     providers.add(rusty_register::RustyRegisterServiceProvider);
//!     providers.add(rusty_register_phonepe::PhonePeServiceProvider);
//! });
//! ```

pub mod admin_config;
pub mod client;
pub mod config;
pub mod gateway;
pub mod http;
pub mod lang;
pub mod models;
pub mod money;
pub mod payments;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use rusty_register::support::core::config as core_config;

pub use config::PhonePeConfig;
pub use gateway::PhonePeGateway;

laravel::db::migrations!(pub fn migrations = "database/migrations");

/// Registers PhonePe with checkout, and the plugin's tables, routes, views, translations, logo
/// and admin configuration fields.
pub struct PhonePeServiceProvider;

impl ServiceProvider for PhonePeServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        app.migrations().add(migrations());
        app.views().namespace("phonepe", laravel::embed!("resources/views"));
        app.routing()
            .web(http::routes)
            .assets("phonepe", laravel::embed!("public"));

        gateway::register(app);
    }

    async fn boot(&self, _app: &Container) -> laravel::Result<()> {
        admin_config::install();

        let key = "payment_methods.phonepe.title";
        if core_config::get(key).is_none() {
            core_config::set(key, "PhonePe".into());
        }

        Ok(())
    }
}
