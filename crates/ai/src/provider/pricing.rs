use super::{Client, Provider, Usage, header};
use crate::inventory::Detail;
use serde::Deserialize;
use serde_json::value::RawValue;

impl Client {
    pub(super) fn price(
        &self,
        usage: &mut Usage,
        requested: &str,
        reported: Option<u64>,
        estimate: Option<f64>,
    ) {
        usage.cost_micros = reported.or_else(|| {
            let micros = estimate?.round();
            (0.0..(i64::MAX as f64))
                .contains(&micros)
                .then_some(micros as u64)
        });
        usage.detail = self.tracking.map(|(credential, provider)| Detail {
            credential,
            provider,
            requested: requested.to_owned(),
            requests: 1,
            priced: usage.cost_micros.is_some().into(),
            reported: reported.is_some().into(),
            reported_micros: reported.unwrap_or_default(),
        });
    }
}

pub(super) fn opper_cost(headers: &header::HeaderMap) -> Option<u64> {
    let mut values = headers.get_all("x-opper-cost").iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    micros(value.trim())
}

// Read the original decimal before serde_json::Value can round it to f64.
// Only these two wire formats define a body price.
pub(super) fn take_json_cost(provider: Provider, path: &str, body: &mut [u8]) -> Option<u64> {
    #[derive(Deserialize)]
    struct Price<'a> {
        #[serde(borrow)]
        cost: &'a RawValue,
    }
    #[derive(Deserialize)]
    struct Decision<'a> {
        #[serde(borrow)]
        usage: Price<'a>,
    }
    let raw = match (provider, path) {
        (Provider::Opper, "chat/completions") => serde_json::from_slice::<Price>(body).ok()?.cost,
        (Provider::OpenRouter, "decisions") => {
            serde_json::from_slice::<Decision>(body).ok()?.usage.cost
        }
        _ => return None,
    }
    .get();
    if !matches!(raw.as_bytes().first(), Some(b'0'..=b'9' | b'-')) {
        return None;
    }
    let amount = micros(raw);
    // A numeric price outside f64 range would invalidate a usable reply.
    // RawValue borrows a subslice of body. Replace just that number, leaving
    // strings and objects intact for the normal credential echo checks.
    let start = raw.as_ptr().addr() - body.as_ptr().addr();
    let end = start + raw.len();
    body[start..end].fill(b' ');
    body[start] = b'0';
    amount
}

// Shift the decimal point without binary rounding at a half-micro boundary.
// Bound both the input and the number of digits processed for an exponent.
fn micros(raw: &str) -> Option<u64> {
    if raw.len() > 96 {
        return None;
    }
    let (mantissa, exponent) = match raw.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().ok()?),
        None => (raw, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = [whole, fraction].concat();
    if whole.is_empty() || !digits.bytes().all(|d| d.is_ascii_digit()) || mantissa.ends_with('.') {
        return None;
    }
    let significant = digits.trim_start_matches('0');
    if significant.is_empty() {
        return Some(0);
    }
    let places = significant.len() as i64 + i64::from(exponent) + 6 - fraction.len() as i64;
    if places < 0 {
        return Some(0);
    }
    if places > 19 {
        return None;
    }
    let mut result = 0u64;
    let mut iter = significant.bytes();
    for _ in 0..places {
        result = result * 10 + u64::from(iter.next().unwrap_or(b'0') - b'0');
    }
    result += u64::from(iter.next().is_some_and(|d| d >= b'5'));
    (result <= i64::MAX as u64).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_prices_use_original_digits_and_overflow_does_not_break_the_reply() {
        let mut chat = br#"{"cost":0.000000499999999999999999,"choices":[1]}"#.to_vec();
        assert_eq!(
            take_json_cost(Provider::Opper, "chat/completions", &mut chat),
            Some(0)
        );
        let mut decision = br#"{"usage":{"cost":9223372036854.775807}}"#.to_vec();
        assert_eq!(
            take_json_cost(Provider::OpenRouter, "decisions", &mut decision),
            Some(i64::MAX as u64)
        );
        let mut overflow = br#"{"cost":1e500,"choices":[1]}"#.to_vec();
        assert_eq!(
            take_json_cost(Provider::Opper, "chat/completions", &mut overflow),
            None
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&overflow).unwrap()["choices"][0],
            1
        );
    }

    #[test]
    fn decimal_usd_is_rounded_once_and_checked() {
        for (raw, expected) in [
            ("0", 0),
            ("0.00000049", 0),
            ("5e-7", 1),
            ("0.0008425", 843),
            ("9.223372036854775807E+12", i64::MAX as u64),
        ] {
            assert_eq!(micros(raw), Some(expected), "{raw}");
        }
        for raw in [
            "",
            "-1",
            "NaN",
            "inf",
            "0, 0",
            "1.2.3",
            "1e90",
            "9223372036854.7758075",
        ] {
            assert_eq!(micros(raw), None, "{raw}");
        }
        let mut headers = header::HeaderMap::new();
        headers.append("x-opper-cost", "0".parse().unwrap());
        assert_eq!(opper_cost(&headers), Some(0));
        headers.append("x-opper-cost", "1".parse().unwrap());
        assert_eq!(opper_cost(&headers), None);
    }
}
