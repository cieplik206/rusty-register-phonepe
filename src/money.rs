//! Amounts in paise, the integer unit every PhonePe amount is expressed in (₹1 = 100 paise).

use laravel::numeric::Decimal;

/// A decimal amount in paise, rounded half up from the four decimals the core keeps (PHP's
/// `(int) round($amount * 100)`); `None` for a negative amount or one that does not fit.
pub fn to_paise(amount: &Decimal) -> Option<i64> {
    let text = amount.with_scale(4).to_string();
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, "0000"));

    if whole.starts_with('-') {
        return None;
    }

    let whole: i64 = whole.parse().ok()?;
    let digits: Vec<i64> = fraction
        .chars()
        .map(|digit| digit.to_digit(10).map(i64::from))
        .collect::<Option<_>>()?;
    let paise = digits.first().copied().unwrap_or(0) * 10 + digits.get(1).copied().unwrap_or(0);
    let round_up = i64::from(digits.get(2).copied().unwrap_or(0) >= 5);

    whole.checked_mul(100)?.checked_add(paise + round_up)
}

/// Paise as an exact decimal amount in rupees.
pub fn from_paise(paise: i64) -> Decimal {
    let sign = if paise < 0 { "-" } else { "" };
    let paise = paise.unsigned_abs();

    format!("{sign}{}.{:02}", paise / 100, paise % 100)
        .parse()
        .expect("a formatted amount parses")
}

/// `₹1,234.50`, for pages and comments.
pub fn format(paise: i64) -> String {
    let rupees = (paise.unsigned_abs() / 100).to_string();
    let mut grouped = String::new();

    for (index, digit) in rupees.chars().enumerate() {
        if index > 0 && (rupees.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }

    format!(
        "{}₹{grouped}.{:02}",
        if paise < 0 { "-" } else { "" },
        paise.unsigned_abs() % 100
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decimal(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    #[test]
    fn counts_paise_exactly_and_rounds_half_up() {
        assert_eq!(to_paise(&decimal("123.45")), Some(12_345));
        assert_eq!(to_paise(&decimal("123.4500")), Some(12_345));
        assert_eq!(to_paise(&decimal("0.01")), Some(1));
        assert_eq!(to_paise(&decimal("10")), Some(1_000));
        assert_eq!(to_paise(&decimal("19.9949")), Some(1_999));
        assert_eq!(to_paise(&decimal("19.9950")), Some(2_000));
        assert_eq!(to_paise(&decimal("0.1 ".trim())), Some(10));
        assert_eq!(to_paise(&decimal("-1.00")), None);
    }

    #[test]
    fn formats_back_exactly() {
        assert_eq!(from_paise(12_345).to_string(), "123.45");
        assert_eq!(from_paise(5).to_string(), "0.05");
        assert_eq!(format(12_345), "₹123.45");
        assert_eq!(format(123_456_789), "₹1,234,567.89");
        assert_eq!(format(100), "₹1.00");
    }
}
