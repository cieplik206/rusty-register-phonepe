//! The plugin's settings: the `PHONEPE_*` environment, which switches the method on and may hold
//! the credentials, over the method's fields in the admin panel's configuration
//! (`sales.payment_methods.phonepe.*`), which stores that already kept them keep using.
//!
//! The values `config('payment_methods.phonepe')` ships in the core are placeholders, never
//! credentials: only rows a store saved in `core_config` are read here.

use laravel::config::Section;
use laravel::time::ExactDuration;
use rusty_register::models::core::CoreConfig;

/// The method's code in carts, orders and the admin configuration.
pub const CODE: &str = "phonepe";

/// The only currency PhonePe settles.
pub const CURRENCY: &str = "INR";

/// The smallest amount PhonePe takes: ₹1.00, in paise.
pub const MINIMUM_AMOUNT: i64 = 100;

/// `PHONEPE_*`. The method stays out of checkout until `PHONEPE_ENABLED` is set, so a store can
/// install and migrate the plugin first.
#[derive(Clone, Debug, Section)]
pub struct PhonePeConfig {
    /// Offer PhonePe at checkout.
    #[env("PHONEPE_ENABLED", default = false)]
    pub enabled: bool,
    /// `true` for PhonePe's UAT sandbox, `false` for production. Unset: the admin panel's
    /// `sandbox` field, else the sandbox.
    #[env("PHONEPE_SANDBOX")]
    pub sandbox: Option<bool>,
    /// The OAuth client of the merchant. Unset: the admin panel's fields.
    #[env("PHONEPE_CLIENT_ID")]
    pub client_id: Option<String>,
    #[env("PHONEPE_CLIENT_SECRET")]
    pub client_secret: Option<String>,
    /// The client version PhonePe issues with the client id. Unset: the admin panel's field, else `1`.
    #[env("PHONEPE_CLIENT_VERSION")]
    pub client_version: Option<String>,
    /// The merchant id, which PhonePe names in its webhooks. Unset: the admin panel's field.
    #[env("PHONEPE_MERCHANT_ID")]
    pub merchant_id: Option<String>,
    /// The username and password of the webhook set in PhonePe's dashboard. When both are set, a
    /// webhook must carry `Authorization: SHA256(username:password)`.
    #[env("PHONEPE_WEBHOOK_USERNAME")]
    pub webhook_username: Option<String>,
    #[env("PHONEPE_WEBHOOK_PASSWORD")]
    pub webhook_password: Option<String>,
    /// The payment API's base URL, when it is neither production's nor the sandbox's.
    #[env("PHONEPE_API_URL")]
    pub api_url: Option<String>,
    /// The OAuth token URL, when it is neither production's nor the sandbox's.
    #[env("PHONEPE_AUTH_URL")]
    pub auth_url: Option<String>,
    /// How long one request to PhonePe may take.
    #[env("PHONEPE_TIMEOUT", seconds, default = 15)]
    pub timeout: ExactDuration,
    /// Seconds the shopper has to pay on PhonePe's page.
    #[env("PHONEPE_EXPIRE_AFTER", default = 1200)]
    pub expire_after: i64,
}

impl PhonePeConfig {
    /// The current application's environment settings.
    pub fn current() -> Self {
        laravel::config().section::<Self>().clone()
    }
}

/// The OAuth client PhonePe's API is called with.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub client_id: String,
    pub client_secret: String,
    pub client_version: String,
    pub merchant_id: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Credentials")
            .field("client_id", &self.client_id)
            .field("merchant_id", &self.merchant_id)
            .finish_non_exhaustive()
    }
}

/// The settings of one channel, resolved from the environment and the admin configuration.
#[derive(Clone, Debug)]
pub struct Settings {
    pub enabled: bool,
    /// The admin panel's status switch; a store that never saved it is not held back by it.
    pub active: bool,
    pub sandbox: bool,
    pub credentials: Option<Credentials>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub image: Option<String>,
    pub sort: i64,
    pub api_url: String,
    pub auth_url: String,
    pub timeout: ExactDuration,
    pub expire_after: i64,
    pub webhook_auth: Option<(String, String)>,
}

impl Settings {
    /// The settings for the channel and locale (the request's when `None`).
    pub async fn load(channel: Option<&str>, locale: Option<&str>) -> laravel::Result<Self> {
        let env = PhonePeConfig::current();
        let core = rusty_register::support::core::current();
        let channel = channel.map(str::to_owned).or_else(|| core.requested_channel_code());
        let locale = locale
            .map(str::to_owned)
            .unwrap_or_else(|| core.requested_locale_code());

        let rows = CoreConfig::query()
            .filter(CoreConfig::code.like(format!("sales.payment_methods.{CODE}.%")))
            .get()
            .await?;
        let rows: Vec<StoredRow> = rows
            .into_iter()
            .map(|row| StoredRow {
                code: row.code,
                value: row.value,
                channel_code: row.channel_code,
                locale_code: row.locale_code,
            })
            .collect();
        let stored = |field: &str| stored_value(&rows, field, channel.as_deref(), &locale);

        let sandbox = env
            .sandbox
            .unwrap_or_else(|| stored("sandbox").is_none_or(|value| truthy(&value)));

        let credentials = (|| {
            Some(Credentials {
                client_id: pick(&env.client_id, stored("client_id"))?,
                client_secret: pick(&env.client_secret, stored("client_secret"))?,
                client_version: pick(&env.client_version, stored("client_version")).unwrap_or_else(|| "1".to_owned()),
                merchant_id: pick(&env.merchant_id, stored("merchant_id"))?,
            })
        })();

        let (api_url, auth_url) = endpoints(&env, sandbox);

        Ok(Self {
            enabled: env.enabled,
            active: stored("active").is_none_or(|value| truthy(&value)),
            sandbox,
            credentials,
            title: stored("title").filter(|title| !title.trim().is_empty()),
            description: stored("description"),
            image: stored("image").filter(|image| !image.trim().is_empty()),
            sort: stored("sort")
                .and_then(|sort| sort.trim().parse::<f64>().ok())
                .map_or(4, |sort| sort as i64),
            api_url,
            auth_url,
            timeout: env.timeout,
            expire_after: env.expire_after.clamp(300, 3600),
            webhook_auth: filled(&env.webhook_username).zip(filled(&env.webhook_password)),
        })
    }

    /// Switched on in the environment, not switched off in the admin panel, and configured.
    pub fn is_offered(&self) -> bool {
        self.enabled && self.active && self.credentials.is_some()
    }
}

/// PhonePe's payment API and OAuth URLs for the environment.
pub fn endpoints(env: &PhonePeConfig, sandbox: bool) -> (String, String) {
    let api = filled(&env.api_url).map(|url| url.trim_end_matches('/').to_owned());
    let auth = filled(&env.auth_url).map(|url| url.trim_end_matches('/').to_owned());

    let (default_api, default_auth) = if sandbox {
        (
            "https://api-preprod.phonepe.com/apis/pg-sandbox",
            "https://api-preprod.phonepe.com/apis/pg-sandbox/v1/oauth/token",
        )
    } else {
        (
            "https://api.phonepe.com/apis/pg",
            "https://api.phonepe.com/apis/identity-manager/v1/oauth/token",
        )
    };

    let api_url = api.unwrap_or_else(|| default_api.to_owned());
    let auth_url = auth.unwrap_or_else(|| default_auth.to_owned());

    (api_url, auth_url)
}

/// A `core_config` row of the method.
struct StoredRow {
    code: String,
    value: String,
    channel_code: Option<String>,
    locale_code: Option<String>,
}

/// The stored value of the field: the row of the channel in the locale, else of the channel,
/// else the row saved for no channel.
fn stored_value(rows: &[StoredRow], field: &str, channel: Option<&str>, locale: &str) -> Option<String> {
    let code = format!("sales.payment_methods.{CODE}.{field}");
    let rows: Vec<&StoredRow> = rows.iter().filter(|row| row.code == code).collect();

    let rank = |row: &&StoredRow| {
        let channel_matches = channel.is_some() && row.channel_code.as_deref() == channel;
        let locale_matches = row.locale_code.as_deref() == Some(locale);

        match (
            channel_matches,
            row.channel_code.is_none(),
            locale_matches,
            row.locale_code.is_none(),
        ) {
            (true, _, true, _) => Some(0),
            (true, _, _, true) => Some(1),
            (true, _, _, _) => Some(2),
            (_, true, true, _) => Some(3),
            (_, true, _, true) => Some(4),
            (_, true, _, _) => Some(5),
            _ => None,
        }
    };

    rows.into_iter()
        .filter_map(|row| rank(&row).map(|rank| (rank, row)))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, row)| row.value.clone())
}

fn pick(env: &Option<String>, stored: Option<String>) -> Option<String> {
    filled(env).or_else(|| stored.as_ref().and_then(|value| filled(&Some(value.clone()))))
}

fn filled(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// PHP truthiness of a stored string: empty and `"0"` are false.
fn truthy(value: &str) -> bool {
    !value.is_empty() && value != "0"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(code: &str, value: &str, channel: Option<&str>, locale: Option<&str>) -> StoredRow {
        StoredRow {
            code: format!("sales.payment_methods.phonepe.{code}"),
            value: value.to_owned(),
            channel_code: channel.map(str::to_owned),
            locale_code: locale.map(str::to_owned),
        }
    }

    #[test]
    fn prefers_the_channel_and_locale_row() {
        let rows = vec![
            row("title", "Global", None, None),
            row("title", "Default", Some("default"), None),
            row("title", "Default EN", Some("default"), Some("en")),
            row("title", "Other", Some("other"), Some("en")),
        ];

        assert_eq!(
            stored_value(&rows, "title", Some("default"), "en").as_deref(),
            Some("Default EN")
        );
        assert_eq!(
            stored_value(&rows, "title", Some("default"), "hi_IN").as_deref(),
            Some("Default")
        );
        assert_eq!(
            stored_value(&rows, "title", Some("third"), "en").as_deref(),
            Some("Global")
        );
        assert_eq!(stored_value(&rows, "sort", Some("default"), "en"), None);
    }

    #[test]
    fn production_and_sandbox_endpoints() {
        let env = PhonePeConfig {
            enabled: true,
            sandbox: None,
            client_id: None,
            client_secret: None,
            client_version: None,
            merchant_id: None,
            webhook_username: None,
            webhook_password: None,
            api_url: None,
            auth_url: None,
            timeout: std::time::Duration::from_secs(15).into(),
            expire_after: 1200,
        };

        let (api, auth) = endpoints(&env, true);
        assert_eq!(api, "https://api-preprod.phonepe.com/apis/pg-sandbox");
        assert_eq!(auth, "https://api-preprod.phonepe.com/apis/pg-sandbox/v1/oauth/token");

        let (api, auth) = endpoints(&env, false);
        assert_eq!(api, "https://api.phonepe.com/apis/pg");
        assert_eq!(auth, "https://api.phonepe.com/apis/identity-manager/v1/oauth/token");

        let env = PhonePeConfig {
            api_url: Some("http://phonepe.test/pg/".into()),
            auth_url: Some("http://phonepe.test/token".into()),
            ..env
        };
        assert_eq!(
            endpoints(&env, false),
            (
                "http://phonepe.test/pg".to_owned(),
                "http://phonepe.test/token".to_owned()
            )
        );
    }
}
