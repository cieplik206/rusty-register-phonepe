//! What installing the plugin adds to the storefront: the gateway, the tables, and the method's
//! section in the admin panel's configuration, once.

use laravel::db;
use laravel::testing::prelude::*;
use rusty_register::payment::gateways;
use serde_json::Value;

use crate::support::enabled;

#[laravel::test(app = enabled)]
async fn the_plugin_registers_its_gateway_tables_and_admin_section(_app: Application) -> laravel::Result<()> {
    assert!(gateways::find("phonepe").is_some());

    for table in ["phonepe_payments", "phonepe_attempts", "phonepe_events"] {
        let exists = db::query!("SELECT to_regclass({table})::text AS name")
            .select_one()
            .await?
            .and_then(|row| row.try_get::<Option<String>>("name").ok().flatten());
        assert_eq!(exists.as_deref(), Some(table));
    }

    let Some(Value::Array(items)) = rusty_register::support::core::config::get("core") else {
        panic!("config('core') lists the configuration");
    };
    let sections: Vec<&Value> = items
        .iter()
        .filter(|item| item["key"] == rusty_register_phonepe::admin_config::KEY)
        .collect();
    assert_eq!(sections.len(), 1);

    let fields: Vec<&str> = sections[0]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|field| field["name"].as_str())
        .collect();
    for field in [
        "active",
        "title",
        "client_id",
        "client_secret",
        "merchant_id",
        "sandbox",
        "sort",
    ] {
        assert!(fields.contains(&field), "{fields:?}");
    }

    Ok(())
}
