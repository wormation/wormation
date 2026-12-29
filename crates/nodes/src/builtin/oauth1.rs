//! OAuth 1.0a request signing (RFC 5849) for plugin connections.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode, percent_encode};
use reqwest::{Request, Url, header};
use ring::hmac;
use zeroize::Zeroizing;

/// Everything except the RFC 3986 unreserved characters.
const RESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

pub(super) struct Keys<'a> {
    pub consumer_key: &'a str,
    pub consumer_secret: &'a str,
    pub token: &'a str,
    pub token_secret: &'a str,
    pub method: &'a str,
}

fn encode(value: impl AsRef<[u8]>) -> String {
    percent_encode(value.as_ref(), RESERVED).to_string()
}

/// Encoded query parameters. `+` means a space, as in form encoding.
fn query(url: &Url) -> Vec<(String, String)> {
    let decode = |part: &str| {
        let part = part.replace('+', " ");
        encode(percent_decode(part.as_bytes()).collect::<Vec<_>>())
    };
    url.query()
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(key), decode(value))
        })
        .collect()
}

fn signature(
    method: &str,
    url: &Url,
    keys: &Keys,
    mut params: Vec<(String, String)>,
) -> Result<String, String> {
    let algorithm = match keys.method {
        "HMAC-SHA256" => hmac::HMAC_SHA256,
        "HMAC-SHA1" => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        _ => return Err("unsupported OAuth 1.0a signature method".into()),
    };
    // RFC 5849, section 3.4.1.3.2: sort the encoded names, then the values.
    params.sort_unstable();
    let params = Zeroizing::new(
        params
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("&"),
    );
    let target = format!("{}{}", url.origin().ascii_serialization(), url.path());
    let base = Zeroizing::new(format!(
        "{}&{}&{}",
        method.to_ascii_uppercase(),
        encode(target),
        encode(params.as_bytes())
    ));
    let key = Zeroizing::new(format!(
        "{}&{}",
        encode(keys.consumer_secret),
        encode(keys.token_secret)
    ));
    let key = hmac::Key::new(algorithm, key.as_bytes());
    Ok(STANDARD.encode(hmac::sign(&key, base.as_bytes())))
}

/// Sign the final request. Each call uses a new nonce, so a request must
/// never be sent twice.
pub(super) fn sign(request: &mut Request, keys: &Keys) -> Result<Zeroizing<String>, String> {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "the worker clock is invalid")?
        .as_secs();
    let nonce = hex::encode(rand::random::<[u8; 16]>());
    sign_at(request, keys, &nonce, timestamp)
}

fn sign_at(
    request: &mut Request,
    keys: &Keys,
    nonce: &str,
    timestamp: u64,
) -> Result<Zeroizing<String>, String> {
    if request.headers().contains_key(header::AUTHORIZATION) {
        return Err("OAuth 1.0a requests cannot set their own Authorization header".into());
    }
    // Form fields belong to the signature. Refuse them instead of sending a
    // request the service must reject.
    if request
        .headers()
        .get_all(header::CONTENT_TYPE)
        .iter()
        .any(|v| {
            v.as_bytes()
                .to_ascii_lowercase()
                .windows(33)
                .any(|part| part == b"application/x-www-form-urlencoded")
        })
    {
        return Err("OAuth 1.0a connections do not support form-encoded bodies".into());
    }
    let mut params = query(request.url());
    if params
        .iter()
        .any(|(key, _)| key.to_ascii_lowercase().contains("oauth_"))
    {
        return Err("OAuth 1.0a requests cannot contain oauth_ query parameters".into());
    }
    // Send exactly the encoding that is signed. Services disagree about `+`.
    if request.url().query().is_some() {
        let query = params
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("&");
        request
            .url_mut()
            .set_query((!query.is_empty()).then_some(query.as_str()));
    }
    let token = encode(keys.token);
    let mut oauth = vec![
        ("oauth_consumer_key", encode(keys.consumer_key)),
        ("oauth_token", token.clone()),
        ("oauth_signature_method", encode(keys.method)),
        ("oauth_timestamp", timestamp.to_string()),
        ("oauth_nonce", encode(nonce)),
        ("oauth_version", "1.0".to_owned()),
    ];
    params.extend(oauth.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
    let signature = signature(request.method().as_str(), request.url(), keys, params)?;
    let encoded = encode(&signature);
    oauth.push(("oauth_signature", encoded.clone()));
    let value = Zeroizing::new(format!(
        "OAuth {}",
        oauth
            .iter()
            .map(|(key, value)| format!("{key}=\"{value}\""))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let mut value = header::HeaderValue::from_str(&value)
        .map_err(|_| "credential has an invalid header value")?;
    value.set_sensitive(true);
    request.headers_mut().insert(header::AUTHORIZATION, value);
    Ok(Zeroizing::new(format!("{signature}\n{encoded}\n{token}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::Method;

    fn keys(method: &str) -> Keys<'_> {
        Keys {
            consumer_key: "ck",
            consumer_secret: "c&s",
            token: "at",
            token_secret: "t s",
            method,
        }
    }

    fn signed(url: &str, method: &str) -> String {
        let mut request = Request::new(Method::GET, url.parse().unwrap());
        let text = sign_at(&mut request, &keys(method), "nonce", 1_700_000_000).unwrap();
        text.split('\n').next().unwrap().to_owned()
    }

    fn groups(count: usize) -> String {
        let query: Vec<_> = (0..count)
            .map(|i| format!("searchCriteria[filter_groups][{i}][filters][0][field]=f{i}"))
            .collect();
        format!("https://shop.example/rest/V1/orders?{}", query.join("&"))
    }

    /// Computed with an independent RFC 5849 implementation. All but the
    /// eleven groups also match Magento 2.4's own `Signature\\Hmac` class,
    /// which sorts decoded names.
    #[test]
    fn signatures_match_independent_vectors() {
        let query = "https://shop.example/rest/default/V1/products?searchCriteria[pageSize]=20&q=a+b%26c/%25%2B!'()*%C3%A4&empty=";
        for (url, sha256, sha1) in [
            (
                "https://shop.example/sub/rest/V1/store/storeViews",
                "y3fqIyDxrXg8Fijg9PvNyagU9bX4HwIXaN9nS7u5Gxc=",
                "g2LQMF4DcynFhNUtIZbkq1GaFtw=",
            ),
            (
                query,
                "8603g7gqAPd4XX1ziA2OnmIV36p0CC7XOE8BqfMcXs8=",
                "DinZOAxwcopZffilvtNA0bkROZw=",
            ),
            (
                "https://shop.example/rest/V1/products/A%20B%C3%A4",
                "/EBcN/fxp0eSLoWpgx2Eh+x2hkUM8RVgJP+fhlRh5uM=",
                "uFlDeJyRmTOad4c/3N+WRrOWPC4=",
            ),
            (
                &groups(10),
                "0580evs/98kdllCsj36CGX5SUTICIQ3y5xX0VqB2lTw=",
                "qHnnETpn1m4xu0MG+xgO06C+DfM=",
            ),
            (
                &groups(11),
                "LXI0IeO1LeqSKmdWwanNMyfaa0Xkj07fErZ1u7wJWQ4=",
                "Lmvk0h8vA7gebNWNjuFwyrJ7GX4=",
            ),
        ] {
            assert_eq!(signed(url, "HMAC-SHA256"), sha256, "{url}");
            assert_eq!(signed(url, "HMAC-SHA1"), sha1, "{url}");
        }
    }

    /// The published example from OAuth Core 1.0, appendix A.
    #[test]
    fn signs_the_oauth_core_example() {
        let url = "http://photos.example.net/photos?file=vacation.jpg&size=original";
        let mut request = Request::new(Method::GET, url.parse().unwrap());
        let keys = Keys {
            consumer_key: "dpf43f3p2l4k3l03",
            consumer_secret: "kd94hf93k423kf44",
            token: "nnch734d00sl2jdk",
            token_secret: "pfkkdhi9sl3r4s00",
            method: "HMAC-SHA1",
        };
        let text = sign_at(&mut request, &keys, "kllo9940pd9333jh", 1_191_242_096).unwrap();
        assert!(text.starts_with("tR3+Ty81lMeYAr/Fid0kMTYa/WM=\n"));
        let header = &request.headers()[header::AUTHORIZATION];
        assert!(header.is_sensitive());
        let header = header.to_str().unwrap();
        assert!(header.starts_with("OAuth oauth_consumer_key=\"dpf43f3p2l4k3l03\", "));
        assert!(header.ends_with("oauth_signature=\"tR3%2BTy81lMeYAr%2FFid0kMTYa%2FWM%3D\""));
        assert!(!header.contains("kd94hf93k423kf44") && !header.contains("pfkkdhi9sl3r4s00"));
    }

    #[test]
    fn sends_the_signed_encoding_with_a_new_nonce() {
        let mut nonces = std::collections::HashSet::new();
        for _ in 0..100 {
            let url = "https://shop.example/x?a[b]=1+2&a=%2b&a=&flag&bytes=%FF#part";
            let mut request = Request::new(Method::GET, url.parse().unwrap());
            sign(&mut request, &keys("HMAC-SHA256")).unwrap();
            assert_eq!(
                request.url().query(),
                Some("a%5Bb%5D=1%202&a=%2B&a=&flag=&bytes=%FF")
            );
            let header = request.headers()[header::AUTHORIZATION].to_str().unwrap();
            let nonce = header.split("oauth_nonce=\"").nth(1).unwrap();
            assert!(nonces.insert(nonce.split('"').next().unwrap().to_owned()));
        }
        assert_ne!(
            signed("https://shop.example/x?a=1&a=2", "HMAC-SHA256"),
            signed("https://shop.example/x?a=1", "HMAC-SHA256"),
            "repeated parameters are signed"
        );
    }

    #[test]
    fn refuses_requests_it_cannot_sign_safely() {
        let client = reqwest::Client::new();
        let url = "https://shop.example/x";
        for builder in [
            client.get(format!("{url}?oauth_token=other")),
            client.get(format!("{url}?a=1&OAuth%5Fnonce=other")),
            client.get(url).header("Authorization", "Bearer other"),
            client
                .post(url)
                .header(
                    "Content-Type",
                    "Application/X-WWW-Form-Urlencoded; charset=utf-8",
                )
                .body("a=1"),
        ] {
            let mut request = builder.build().unwrap();
            let before = request.headers().get(header::AUTHORIZATION).cloned();
            assert!(sign(&mut request, &keys("HMAC-SHA256")).is_err());
            assert_eq!(
                request.headers().get(header::AUTHORIZATION),
                before.as_ref()
            );
        }
        let mut request = client.get(url).build().unwrap();
        assert!(sign(&mut request, &keys("PLAINTEXT")).is_err());
        let mut request = client.post(url).json(&1).build().unwrap();
        sign(&mut request, &keys("HMAC-SHA256")).unwrap();
    }
}
