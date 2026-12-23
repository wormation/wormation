use std::sync::Mutex;

use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_db::Uuid;
use wormation_nodes::{ItemError, RunInfo};

use super::*;

const PASSWORD: &str = "pa<ss&word \"ü\"";
const V11: &str = "http://schemas.xmlsoap.org/soap/envelope/";
const V12: &str = "http://www.w3.org/2003/05/soap-envelope";

type Calls = Arc<Mutex<Vec<(HeaderMap, String)>>>;

/// Answers with the text of the `reply` element, or with an order that repeats the request's ID.
async fn server() -> (String, Calls) {
    let calls = Calls::default();
    let log = calls.clone();
    let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap, body: Bytes| {
        let log = log.clone();
        async move {
            let text = String::from_utf8(body.to_vec()).unwrap();
            log.lock().unwrap().push((headers, text.clone()));
            reply(uri.path(), &text).await
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, calls)
}

async fn reply(path: &str, request: &str) -> Response {
    let soap = |code: u16, namespace: &str, content: &str| {
        let text = format!(
            "<?xml version=\"1.0\"?><e:Envelope xmlns:e=\"{namespace}\" xmlns:o=\"urn:orders\" xmlns:xsd=\"urn:xsd\" xmlns:unused=\"urn:unused\">\
             <e:Header><o:trace>t1</o:trace></e:Header><e:Body>{content}</e:Body></e:Envelope>"
        );
        (StatusCode::from_u16(code).unwrap(), text).into_response()
    };
    let fault = "<e:Fault><faultcode>e:Client</faultcode><faultstring>no such order</faultstring><detail>private</detail></e:Fault>";
    let status = |code: u16, text: &str| {
        (StatusCode::from_u16(code).unwrap(), text.to_owned()).into_response()
    };
    match path {
        "/fault200" => soap(200, V11, fault),
        "/fault500" => soap(500, V11, fault),
        "/fault12" => soap(
            500,
            V12,
            "<e:Fault><e:Code><e:Value>e:Sender</e:Value><e:Subcode><e:Value>o:Missing</e:Value></e:Subcode></e:Code>\
             <e:Reason><e:Text xml:lang=\"en\">not found</e:Text><e:Text xml:lang=\"de\">fehlt</e:Text></e:Reason></e:Fault>",
        ),
        "/longfault" => soap(
            500,
            V11,
            &format!(
                "<e:Fault><faultcode>e:Server</faultcode><faultstring>{}</faultstring></e:Fault>",
                "ä".repeat(5000)
            ),
        ),
        // An application element that is not a SOAP fault.
        "/notfault" => soap(
            200,
            V11,
            "<o:Fault><o:faultstring>fine</o:faultstring></o:Fault>",
        ),
        "/empty" => status(202, ""),
        "/error" => status(502, "<html>bad gateway</html>"),
        "/plain500" => soap(500, V11, "<o:Order/>"),
        "/html" => status(200, "<html><body>login</body></html>"),
        "/echo" => status(500, request),
        "/dtd" => status(
            200,
            "<!DOCTYPE x [<!ENTITY e SYSTEM \"file:///etc/passwd\">]><x>&e;</x>",
        ),
        "/deep" => soap(
            200,
            V11,
            &format!("{}{}", "<a>".repeat(70), "</a>".repeat(70)),
        ),
        "/large" => status(200, &" ".repeat(MAX_RESPONSE + 1)),
        "/latin1" => (StatusCode::OK, vec![0xe4]).into_response(),
        "/redirect" => (StatusCode::FOUND, [("location", "/ok")]).into_response(),
        "/mtom" => ([("content-type", "multipart/related; boundary=x")], "--x--").into_response(),
        "/slow" => {
            tokio::time::sleep(Duration::from_secs(5)).await;
            status(200, "")
        }
        _ => {
            let id = request
                .split_once("<o:id>")
                .and_then(|(_, rest)| rest.split_once("</o:id>"))
                .map_or("", |(id, _)| id);
            soap(
                200,
                V11,
                &format!(
                    "<o:Order><o:id>{id}</o:id><o:line kind=\"xsd:string\">1</o:line><o:line>2</o:line></o:Order>"
                ),
            )
        }
    }
}

struct Resolver(String);

#[async_trait]
impl CredentialResolver for Resolver {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        let (kind, name, secret) = if id == Uuid::nil() {
            ("httpBasic", "password", PASSWORD)
        } else {
            ("httpBearer", "token", "http-token")
        };
        Ok(Resolved {
            kind: kind.into(),
            public: [
                ("origin".into(), self.0.clone()),
                ("username".into(), "e&rp".into()),
            ]
            .into(),
            secrets: SecretFields::from_strings([(name.into(), secret.into())].into()),
        })
    }
}

async fn run(
    origin: &str,
    config: Value,
    items: Vec<Value>,
    collect: bool,
) -> Result<(Vec<Value>, Vec<ItemError>), String> {
    let ctx = NodeContext {
        node_id: "soap",
        config: &config,
        inputs: PortItems::from([(MAIN.into(), items)]),
        run: RunInfo {
            timezone: Default::default(),
            run_id: "run",
            tenant_id: None,
            manual: false,
            input: &Value::Null,
            variables: &Value::Null,
        },
        resumed: false,
        credentials: &Resolver(origin.into()),
        collect_item_errors: collect,
        cancellation: Default::default(),
        node_outputs: None,
        lineage: None,
        ai: None,
    };
    match Soap(HttpOptions::default()).execute(ctx).await {
        Ok(NodeResult::Output(mut output)) => Ok((output.remove(MAIN).unwrap(), Vec::new())),
        Ok(NodeResult::OutputWithErrors { mut output, errors }) => {
            Ok((output.remove(MAIN).unwrap_or_default(), errors))
        }
        Ok(_) => panic!("unexpected result"),
        Err(error) => Err(error.to_string()),
    }
}

fn order(url: &str) -> Value {
    json!({"endpoint": url, "action": "urn:orders/GetOrder",
        "body": "<o:GetOrder xmlns:o=\"urn:orders\"><o:id>{{ escapeHtml($json.id) }}</o:id></o:GetOrder>"})
}

#[test]
fn the_configuration_is_checked_before_a_run() {
    Config::new(&order("https://example.test")).unwrap();
    for (key, value) in [
        ("endpoint", json!(" ")),
        ("version", json!("2.0")),
        ("bodyFormat", json!("json")),
        ("timeoutSeconds", json!(0)),
        ("timeoutSeconds", json!(301)),
        ("useRawData", json!("yes")),
        ("header", json!(1)),
    ] {
        let mut config = order("https://example.test");
        config[key] = value;
        assert!(Config::new(&config).is_err(), "{key}");
    }
    let mut config = order("https://example.test");
    config["bodyFormat"] = json!("values");
    assert!(Config::new(&config).is_err());
}

#[tokio::test]
async fn both_versions_send_the_expected_message() {
    let (url, calls) = server().await;
    let id = "A & <B> \"q\" 'x' Zoë 🚀";
    let (output, _) = run(&url, order(&url), vec![json!({"id": id})], false)
        .await
        .unwrap();
    let expected = json!({"o:Order": {"o:id": id, "xmlns:o": "urn:orders", "xmlns:xsd": "urn:xsd",
        "o:line": [{"#text": "1", "kind": "xsd:string"}, "2"]}});
    assert_eq!(output, std::slice::from_ref(&expected));
    {
        let (headers, text) = calls.lock().unwrap().remove(0);
        assert_eq!(headers["content-type"], "text/xml; charset=utf-8");
        assert_eq!(headers["soapaction"], "\"urn:orders/GetOrder\"");
        assert_eq!(
            text,
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
             <soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\">\
             <soap:Body xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\">\
             <o:GetOrder xmlns:o=\"urn:orders\"><o:id>A &amp; &lt;B&gt; &quot;q&quot; &#39;x&#39; Zoë 🚀</o:id></o:GetOrder>\
             </soap:Body></soap:Envelope>"
        );
    }

    // The response can be edited and sent back as values.
    let mut config = order(&url);
    config["version"] = json!("1.2");
    config["bodyFormat"] = json!("values");
    config["body"] = json!("{{ $json }}");
    config["header"] =
        json!("<t:trace xmlns:t=\"urn:t\">{{ $json['o:Order']['xmlns:o'] }}</t:trace>");
    config["useRawData"] = json!(true);
    let (output, _) = run(&url, config, output, false).await.unwrap();
    assert_eq!(output[0]["body"], expected);
    assert_eq!(output[0]["status"], 200);
    assert_eq!(output[0]["header"], json!({"o:trace": "t1"}));
    assert!(output[0]["headers"]["content-type"].is_string());
    let (headers, text) = calls.lock().unwrap().remove(0);
    assert_eq!(
        headers["content-type"],
        "application/soap+xml; charset=utf-8; action=\"urn:orders/GetOrder\""
    );
    assert!(!headers.contains_key("soapaction"));
    assert!(
        text.contains("<soap:Header><t:trace xmlns:t=\"urn:t\">urn:orders</t:trace></soap:Header>")
    );
    assert!(text.contains(V12) && !text.contains(V11));

    let mut config = order(&url);
    config["bodyFormat"] = json!("values");
    config["body"] = json!(
        "{\"o:Get\": {\"@attributes\": {\"xmlns:o\": \"urn:orders\"}, \"o:id\": \"{{ $json.id }}\", \"o:n\": 7, \"o:ok\": true, \"o:none\": null}}"
    );
    run(&url, config, vec![json!({"id": id})], false)
        .await
        .unwrap();
    let text = calls.lock().unwrap().remove(0).1;
    for part in [
        "A &amp; &lt;B",
        "<o:n>7</o:n>",
        "<o:ok>true</o:ok>",
        "Zoë 🚀",
    ] {
        assert!(text.contains(part), "{text}");
    }
}

#[tokio::test]
async fn faults_and_invalid_responses_fail_their_item() {
    let (url, _) = server().await;
    let mut config = order("");
    config["endpoint"] = json!(format!("{url}/{{{{ $json.path }}}}"));
    let cases = [
        ("fault200", "SOAP fault e:Client: no such order"),
        ("fault500", "SOAP fault e:Client: no such order"),
        ("fault12", "SOAP fault e:Sender (o:Missing): not found"),
        ("longfault", "SOAP fault e:Server: ää"),
        (
            "error",
            "502 Bad Gateway and no SOAP message: <html>bad gateway",
        ),
        ("plain500", "500 Internal Server Error and no SOAP fault"),
        ("html", "its root element is `html`"),
        ("dtd", "DOCTYPE is not supported"),
        ("deep", "not a SOAP message"),
        ("large", "exceeds 8 MiB"),
        ("latin1", "it is not UTF-8"),
        ("redirect", "not followed"),
        ("mtom", "attachments"),
    ];
    let mut items: Vec<_> = cases
        .iter()
        .map(|(path, _)| json!({"path": path, "id": "1"}))
        .collect();
    items.extend(["notfault", "empty", "ok"].map(|path| json!({"path": path, "id": "1"})));
    let (output, errors) = run(&url, config.clone(), items.clone(), true)
        .await
        .unwrap();
    assert_eq!(errors.len(), cases.len());
    for ((path, expected), error) in cases.iter().zip(&errors) {
        assert!(error.error.contains(expected), "{path}: {}", error.error);
        assert!(!error.error.contains("private"));
        assert!(
            error.error.len() <= MAX_FAULT + "item 99: ".len(),
            "{path}: {}",
            error.error.len()
        );
    }
    assert_eq!(output.len(), 3);
    assert_eq!(output[0]["o:Fault"]["o:faultstring"], "fine");
    assert_eq!(output[1], json!({}));
    let error = run(&url, config.clone(), items, false).await.unwrap_err();
    assert!(error.contains("no such order"), "{error}");

    config["timeoutSeconds"] = json!(1);
    let slow = vec![json!({"path": "slow", "id": "1"})];
    let error = run(&url, config, slow, false).await.unwrap_err();
    assert!(
        error.contains("timed out; it may have taken effect"),
        "{error}"
    );
}

#[tokio::test]
async fn invalid_requests_are_not_sent() {
    let (url, calls) = server().await;
    for (key, value, expected) in [
        ("body", json!("<a>"), "the body is not valid XML"),
        ("body", json!("<a>{{ $json.id }}</a>"), "escapeHtml"),
        ("body", json!("</soap:Body><soap:Body>"), "not valid XML"),
        ("body", json!("<!DOCTYPE a><a/>"), "DOCTYPE"),
        ("body", json!("<o:a/>"), "not valid XML"),
        (
            "body",
            json!("<s:Envelope xmlns:s=\"x\"><s:Body/></s:Envelope>"),
            "only the content",
        ),
        (
            "body",
            json!(format!("<a>{}</a>", "x".repeat(MAX_REQUEST))),
            "exceeds 1 MiB",
        ),
        (
            "header",
            json!("</soap:Header><soap:Header>"),
            "the header is not valid XML",
        ),
        ("action", json!("a\"; x=\"b"), "quotes"),
        ("action", json!("a\nb"), "line breaks"),
        ("endpoint", json!("file:///etc/passwd"), "http://"),
        ("endpoint", json!("nowhere"), "valid URL"),
    ] {
        let mut config = order(&url);
        config[key] = value;
        let error = run(&url, config, vec![json!({"id": "<b"})], false)
            .await
            .unwrap_err();
        assert!(error.contains(expected), "{key}: {error}");
    }
    assert!(calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn credentials_reach_only_their_endpoint_and_stay_secret() {
    let (url, calls) = server().await;
    let mut config = order(&url);
    config["securityCredential"] = json!(Uuid::nil());
    config["credential"] = json!(Uuid::new_v4());
    config["header"] = json!("<t:trace xmlns:t=\"urn:t\"/>");
    let item = vec![json!({"id": "1"})];
    run(&url, config.clone(), item.clone(), false)
        .await
        .unwrap();
    let (headers, text) = calls.lock().unwrap().remove(0);
    assert_eq!(headers["authorization"], "Bearer http-token");
    let sent = xml_values(&text);
    let token = &sent["soap:Envelope"]["soap:Header"]["wsse:Security"];
    assert_eq!(token["soap:mustUnderstand"], "1");
    assert_eq!(token["wsse:UsernameToken"]["wsse:Username"], "e&rp");
    assert_eq!(
        token["wsse:UsernameToken"]["wsse:Password"]["#text"],
        PASSWORD
    );

    // The server repeats the whole message, with the password in its escaped form.
    config["endpoint"] = json!(format!("{url}/echo"));
    let error = run(&url, config.clone(), item.clone(), false)
        .await
        .unwrap_err();
    assert!(
        !error.contains("pa&lt;ss") && !error.contains(PASSWORD),
        "{error}"
    );
    calls.lock().unwrap().clear();

    // Neither credential goes to another origin.
    for field in ["credential", "securityCredential"] {
        let mut config = config.clone();
        config.as_object_mut().unwrap().remove(field);
        let error = run("https://other.example.test", config, item.clone(), false)
            .await
            .unwrap_err();
        assert!(error.contains("exact origin"), "{error}");
    }
    config["endpoint"] = json!("http://erp.example.test/orders");
    config.as_object_mut().unwrap().remove("credential");
    let error = run("http://erp.example.test", config, item, false)
        .await
        .unwrap_err();
    assert!(error.contains("WS-Security needs https://"), "{error}");
    assert!(calls.lock().unwrap().is_empty());
}

fn xml_values(text: &str) -> Value {
    wormation_nodes::xml_values(text).unwrap()
}
