//! The method's fields in the admin panel's configuration (Sales → Payment Methods → PhonePe),
//! under the keys the core's PhonePe used, so the values stores saved keep applying. Added to
//! `config('core')` only when the core does not declare the section itself.

use rusty_register::support::core::config;
use serde_json::{Value, json};

/// The section's key in `config('core')`.
pub const KEY: &str = "sales.payment_methods.phonepe";

/// The section as `config('core')` declares a payment method.
pub fn section() -> Value {
    let field = |name: &str, title: &str, kind: &str, extra: Value| {
        let mut field = json!({
            "name": name,
            "title": title,
            "type": kind,
            "channel_based": true,
            "locale_based": false,
        });
        if name != "active" {
            field["depends"] = json!("active:1");
        }
        if let (Value::Object(field), Value::Object(extra)) = (&mut field, extra) {
            field.extend(extra);
        }
        field
    };

    json!({
        "key": KEY,
        "name": "PhonePe",
        "info": "Configure the PhonePe payment method. Payments are taken in INR only.",
        "sort": 4,
        "fields": [
            field("active", "admin::app.configuration.index.sales.payment-methods.status", "boolean", json!({})),
            field("title", "admin::app.configuration.index.sales.payment-methods.title", "text", json!({ "locale_based": true })),
            field(
                "description",
                "admin::app.configuration.index.sales.payment-methods.description",
                "textarea",
                json!({ "locale_based": true }),
            ),
            field(
                "image",
                "admin::app.configuration.index.sales.payment-methods.logo",
                "image",
                json!({
                    "info": "admin::app.configuration.index.sales.payment-methods.logo-information",
                    "validation": "mimes:bmp,jpeg,jpg,png,webp",
                }),
            ),
            field(
                "client_id",
                "Client ID",
                "password",
                json!({ "info": "The Client ID from the PhonePe dashboard. PHONEPE_CLIENT_ID overrides it." }),
            ),
            field(
                "client_secret",
                "Client Secret",
                "password",
                json!({ "info": "The Client Secret from the PhonePe dashboard. PHONEPE_CLIENT_SECRET overrides it." }),
            ),
            field(
                "client_version",
                "Client Version",
                "text",
                json!({ "info": "The client version PhonePe issued with the Client ID (1 when empty)." }),
            ),
            field(
                "merchant_id",
                "Merchant ID",
                "text",
                json!({ "info": "The Merchant ID from the PhonePe dashboard. PHONEPE_MERCHANT_ID overrides it." }),
            ),
            field("sandbox", "Sandbox (UAT)", "boolean", json!({})),
            field(
                "sort",
                "admin::app.configuration.index.sales.payment-methods.sort-order",
                "number",
                json!({ "validation": "integer|min:1" }),
            ),
        ],
    })
}

/// Adds the section to `config('core')` of the current application when it lacks it.
pub fn install() {
    let mut items = match config::get("core") {
        Some(Value::Array(items)) => items.clone(),
        _ => return,
    };

    if items.iter().any(|item| item["key"] == KEY) {
        return;
    }

    let position = items
        .iter()
        .position(|item| {
            item["key"].as_str().is_some_and(|key| {
                key.starts_with("sales.payment_methods.") && item["sort"].as_i64().unwrap_or_default() > 4
            })
        })
        .unwrap_or(items.len());

    items.insert(position, section());
    config::set("core", Value::Array(items));
}
