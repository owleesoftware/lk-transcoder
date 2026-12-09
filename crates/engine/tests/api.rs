use std::time::Duration;

use engine::api::{
    ApiError, CheckIn, CheckInAnswer, Client, Credentials, FoundDrive, ImageSettings, JobInHand,
    Kind, Metadata, Output, PairedTranscoder, Reason, SentPart, VideoSettings, WantedDrive, pair,
};
use engine::code::{CodeError, PairingCode, parse_code};
use serde_json::json;
use url::Url;
use uuid::Uuid;
use wiremock::matchers::{header, header_exists, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const KEY: &str = "lk_secret_key_value";
const TOKEN: &str = "pairing.token.value";

fn ok(text: &str) -> PairingCode {
    parse_code(text).unwrap_or_else(|e| panic!("{text:?} should parse: {e:?}"))
}

#[test]
fn parse_code_table() {
    let c = ok("https://api.example.org#abc.def.ghi");
    assert_eq!(c.server.as_str(), "https://api.example.org/");
    assert_eq!(c.token, "abc.def.ghi");
    assert_eq!(ok("  https://api.example.org#t \r\n").token, "t");
    assert_eq!(ok("https://api.example.org/#t").server.path(), "/");
    assert_eq!(ok("http://127.0.0.1:8329#t").server.port(), Some(8329));
    assert_eq!(ok("http://localhost:8329#t").token, "t");
    assert_eq!(ok("https://x.example.org#a#b#c").token, "a#b#c");

    let err = |text: &str| parse_code(text).unwrap_err();
    assert_eq!(err(""), CodeError::Empty);
    assert_eq!(err(" \n "), CodeError::Empty);
    assert_eq!(err("https://api.example.org"), CodeError::NoToken);
    assert_eq!(err("https://api.example.org#"), CodeError::NoToken);
    assert_eq!(err("api.example.org#t"), CodeError::BadAddress);
    assert_eq!(err("ftp://x#t"), CodeError::BadAddress);
    assert_eq!(err("https://x/path#t"), CodeError::BadAddress);
    assert_eq!(err("https://u@x#t"), CodeError::BadAddress);
    assert_eq!(err("https://x?q=1#t"), CodeError::BadAddress);
}

#[test]
fn code_needs_https() {
    assert_eq!(
        parse_code("http://api.example.org#t").unwrap_err(),
        CodeError::NotSecure
    );
    assert_eq!(
        parse_code("http://192.168.1.5:8329#t").unwrap_err(),
        CodeError::NotSecure
    );
}

#[test]
fn debug_hides_secrets() {
    let code = ok(&format!("https://api.example.org#{TOKEN}"));
    assert!(!format!("{code:?}").contains(TOKEN));
    let credentials = creds(&Url::parse("https://api.example.org").unwrap());
    let text = format!("{credentials:?}");
    assert!(!text.contains(KEY));
    assert!(text.contains("***"));
    let source = engine::api::Source {
        url: Some("https://bucket.example.org/o?X-Signature=sig123".into()),
        drive: None,
        object_id: Uuid::nil(),
        size: 1,
        hash_wanted: false,
    };
    assert!(!format!("{source:?}").contains("sig123"));
    let plan = engine::api::UploadPlan {
        url: Some("https://bucket.example.org/o?X-Signature=sig123".into()),
        headers: None,
        part_bytes: 0,
        parts: 0,
    };
    assert!(!format!("{plan:?}").contains("sig123"));
    let part = engine::api::PartAddress {
        number: 1,
        url: "https://bucket.example.org/o?X-Signature=sig123".into(),
    };
    assert!(!format!("{part:?}").contains("sig123"));
}

fn creds(server: &Url) -> Credentials {
    Credentials {
        server: server.clone(),
        key: KEY.into(),
        account: "ana".into(),
    }
}

fn client(server: &MockServer) -> Client {
    Client::new(creds(&Url::parse(&server.uri()).unwrap()))
}

fn body_of(request: &Request) -> serde_json::Value {
    serde_json::from_slice(&request.body).unwrap()
}

fn json_answer(status: u16, value: serde_json::Value) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(value)
}

#[tokio::test]
async fn client_speaks_the_routes() {
    let server = MockServer::start().await;
    let job = Uuid::from_u128(1);
    let asset = Uuid::from_u128(2);
    let object = Uuid::from_u128(3);
    let bearer = format!("Bearer {KEY}");

    Mock::given(method("POST"))
        .and(path("/library/transcoder/pair"))
        .and(header("content-type", "application/json"))
        .respond_with(json_answer(
            200,
            json!({"key": KEY, "account": "ana", "transcoder": {"id": Uuid::nil(), "name": "Desk", "extra": 1}}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/library/transcoder/check-in"))
        .and(header("authorization", bearer.as_str()))
        .and(header("content-type", "application/json"))
        .respond_with(json_answer(
            200,
            json!({"name": "Desk", "cancelled": false, "added": true, "job": {
                "id": job, "kind": "IMAGE", "recipeName": "Web", "future": 1,
                "settings": {"maxWidth": 100, "maxHeight": 50, "maxBytes": 9000, "format": "WEBP"},
                "asset": {"id": asset, "name": "a.png", "size": 12, "contentType": "image/png", "objectId": object}
            }}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/library/transcoder/jobs/{job}/source")))
        .and(header("authorization", bearer.as_str()))
        .respond_with(json_answer(
            200,
            json!({"url": "https://bucket.example.org/o?sig=1", "expiresAt": "2026-01-01T00:00:00Z", "objectId": object, "size": 12}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/library/transcoder/jobs/{job}/output")))
        .and(header("authorization", bearer.as_str()))
        .respond_with(json_answer(
            200,
            json!({"upload": {"url": null, "headers": null, "partBytes": 5, "parts": 3, "expiresAt": "2026-01-01T00:00:00Z"}}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/library/transcoder/jobs/{job}/parts")))
        .and(header("authorization", bearer.as_str()))
        .respond_with(json_answer(
            200,
            json!({"parts": [{"number": 2, "url": "https://bucket.example.org/p2"}, {"number": 3, "url": "https://bucket.example.org/p3"}]}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/library/transcoder/jobs/{job}/done")))
        .and(header("authorization", bearer.as_str()))
        .respond_with(json_answer(200, json!({"variant": {"id": Uuid::nil()}})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/library/transcoder/jobs/{job}/fail")))
        .and(header("authorization", bearer.as_str()))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;

    let code = ok(&format!("{}#{TOKEN}", server.uri()));
    let (credentials, transcoder) = pair(&code).await.unwrap();
    assert_eq!(credentials.key, KEY);
    assert_eq!(credentials.account, "ana");
    assert_eq!(credentials.server.as_str(), code.server.as_str());
    assert_eq!(
        transcoder,
        PairedTranscoder {
            id: Uuid::nil(),
            name: "Desk".into()
        }
    );

    let client = client(&server);
    let answer = client
        .check_in(&CheckIn {
            app_version: "0.2.0".into(),
            gpu_encoder: None,
            paused: false,
            job: Some(JobInHand {
                id: job,
                progress: 40,
            }),
            drives: None,
        })
        .await
        .unwrap();
    assert_eq!(answer.name, "Desk");
    assert!(!answer.cancelled);
    let next = answer.job.unwrap();
    assert_eq!(next.id, job);
    assert_eq!(next.kind, Kind::Image);
    assert_eq!(next.recipe_name, "Web");
    assert_eq!(next.settings["maxBytes"], 9000);
    assert_eq!(next.asset.content_type, "image/png");
    assert_eq!(next.asset.object_id, object);

    let source = client.source(job).await.unwrap();
    assert_eq!(
        source.url.as_deref(),
        Some("https://bucket.example.org/o?sig=1")
    );
    assert!(source.drive.is_none());
    assert_eq!((source.size, source.object_id), (12, object));

    let plan = client
        .output(
            job,
            &Output {
                size: 7,
                content_type: "image/webp".into(),
                width: 10,
                height: 5,
            },
        )
        .await
        .unwrap();
    assert_eq!((plan.url, plan.headers), (None, None));
    assert_eq!((plan.part_bytes, plan.parts), (5, 3));

    let parts = client.parts(job, &[2, 3]).await.unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(
        (parts[1].number, parts[1].url.as_str()),
        (3, "https://bucket.example.org/p3")
    );

    client
        .done(
            job,
            &[SentPart {
                number: 1,
                etag: "\"e1\"".into(),
            }],
        )
        .await
        .unwrap();
    client.done(job, &[]).await.unwrap();
    client
        .fail(job, Reason::UnsupportedInput, &"é".repeat(300))
        .await
        .unwrap();

    let seen = server.received_requests().await.unwrap();
    let bodies: Vec<_> = seen.iter().map(body_of).collect();
    assert_eq!(bodies[0], json!({"token": TOKEN}));
    assert!(seen[0].headers.get("authorization").is_none());
    assert_eq!(
        bodies[1],
        json!({"appVersion": "0.2.0", "gpuEncoder": null, "paused": false, "job": {"id": job, "progress": 40}})
    );
    assert_eq!(
        seen[1].headers.get("authorization").unwrap(),
        bearer.as_str()
    );
    assert_eq!(bodies[2], json!({}));
    assert_eq!(
        bodies[3],
        json!({"size": 7, "contentType": "image/webp", "width": 10, "height": 5})
    );
    assert_eq!(bodies[4], json!({"numbers": [2, 3]}));
    assert_eq!(
        bodies[5],
        json!({"parts": [{"number": 1, "etag": "\"e1\""}]})
    );
    assert_eq!(bodies[6], json!({}));
    assert_eq!(bodies[7]["reason"], "unsupported_input");
    assert_eq!(bodies[7]["detail"].as_str().unwrap().chars().count(), 200);
    assert_eq!(bodies[7].as_object().unwrap().len(), 2);
    for r in &seen {
        assert_eq!(r.headers.get("content-type").unwrap(), "application/json");
        let agent = r.headers.get("user-agent").unwrap().to_str().unwrap();
        assert_eq!(agent, format!("lk-transcoder/{}", engine::VERSION));
    }
}

#[tokio::test]
async fn check_in_without_a_job_or_with_a_cancel() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/library/transcoder/check-in"))
        .and(header_exists("authorization"))
        .respond_with(json_answer(
            200,
            json!({"name": "Desk", "cancelled": true, "job": null}),
        ))
        .mount(&server)
        .await;
    let answer = client(&server)
        .check_in(&CheckIn {
            app_version: "0.2.0".into(),
            gpu_encoder: Some("nvenc".into()),
            paused: true,
            job: None,
            drives: None,
        })
        .await
        .unwrap();
    assert!(answer.cancelled && answer.job.is_none());
    let seen = server.received_requests().await.unwrap();
    assert_eq!(
        body_of(&seen[0]),
        json!({"appVersion": "0.2.0", "gpuEncoder": "nvenc", "paused": true, "job": null})
    );
}

/// From 0.4.0 the check-in says the drives found, with each marker's proof,
/// and the answer names the drives wanted.
#[tokio::test]
async fn check_in_says_the_drives_found_and_hears_those_wanted() {
    let server = MockServer::start().await;
    let (found, wanted) = (Uuid::from_u128(21), Uuid::from_u128(22));
    Mock::given(method("POST"))
        .and(path("/library/transcoder/check-in"))
        .respond_with(json_answer(
            200,
            json!({"name": "Desk", "cancelled": false, "job": null,
                   "drives": [{"locationId": wanted, "name": "photos"}]}),
        ))
        .mount(&server)
        .await;
    let drive = FoundDrive {
        location_id: found,
        path: r"\\nas\photos".into(),
        proof: "the-proof".into(),
    };
    let answer = client(&server)
        .check_in(&CheckIn {
            drives: Some(vec![drive.clone()]),
            ..check()
        })
        .await
        .unwrap();
    assert_eq!(
        answer.drives,
        [WantedDrive {
            location_id: wanted,
            name: "photos".into()
        }]
    );
    let seen = server.received_requests().await.unwrap();
    assert_eq!(
        body_of(&seen[0])["drives"],
        json!([{"locationId": found, "path": r"\\nas\photos", "proof": "the-proof"}])
    );
    assert!(!format!("{drive:?}").contains("the-proof"));
    // None found is an empty list, never left out.
    let none = serde_json::to_value(CheckIn {
        drives: Some(Vec::new()),
        ..check()
    })
    .unwrap();
    assert_eq!(none["drives"], json!([]));
}

/// A server before 0.4.0 answers no `drives`; `null` is none too.
#[test]
fn an_answer_without_drives_wants_none() {
    for answer in [
        json!({"name": "Desk", "cancelled": false, "job": null}),
        json!({"name": "Desk", "cancelled": false, "job": null, "drives": null}),
    ] {
        let read: CheckInAnswer = serde_json::from_value(answer).unwrap();
        assert!(read.drives.is_empty());
    }
}

/// `hashWanted` says the asset has no content hash yet; a server before it
/// leaves it out, which is not wanted.
#[test]
fn the_source_says_whether_a_hash_is_wanted() {
    let source = |extra: serde_json::Value| {
        let mut answer =
            json!({"url": "https://bucket.example.org/o", "objectId": Uuid::nil(), "size": 1});
        answer
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value::<engine::api::Source>(answer).unwrap()
    };
    assert!(source(json!({"hashWanted": true})).hash_wanted);
    assert!(!source(json!({"hashWanted": false})).hash_wanted);
    assert!(!source(json!({})).hash_wanted);
}

/// The hash goes alone in its body (device routes refuse unknown fields);
/// the server answers 204, and 404 when the job is no longer the app's.
#[tokio::test]
async fn source_hash_sends_the_hash_alone() {
    let server = MockServer::start().await;
    let (job, gone) = (Uuid::from_u128(5), Uuid::from_u128(6));
    let hash = engine::hash::content_hash(b"hello world");
    Mock::given(method("POST"))
        .and(path(format!("/library/transcoder/jobs/{job}/source-hash")))
        .and(header("authorization", format!("Bearer {KEY}").as_str()))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/library/transcoder/jobs/{gone}/source-hash")))
        .respond_with(json_answer(404, json!({"error": "not_found"})))
        .mount(&server)
        .await;
    let client = client(&server);
    client.source_hash(job, &hash).await.unwrap();
    assert!(matches!(
        client.source_hash(gone, &hash).await,
        Err(ApiError::Gone)
    ));
    let seen = server.received_requests().await.unwrap();
    assert_eq!(body_of(&seen[0]), json!({ "hash": hash }));
}

#[tokio::test]
async fn client_maps_refusals() {
    let server = MockServer::start().await;
    let job = Uuid::from_u128(4);
    let route = |name: &str| format!("/library/transcoder/{name}");
    Mock::given(path(route("check-in")))
        .respond_with(json_answer(401, json!({"error": "unauthorized"})))
        .mount(&server)
        .await;
    Mock::given(path(route(&format!("jobs/{job}/source"))))
        .respond_with(json_answer(404, json!({"error": "not_found"})))
        .mount(&server)
        .await;
    Mock::given(path(route(&format!("jobs/{job}/output"))))
        .respond_with(json_answer(409, json!({"error": "quota_exceeded"})))
        .mount(&server)
        .await;
    Mock::given(path(route(&format!("jobs/{job}/done"))))
        .respond_with(json_answer(404, json!({"error": "not_found"})))
        .mount(&server)
        .await;
    Mock::given(path(route(&format!("jobs/{job}/parts"))))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    Mock::given(path(route(&format!("jobs/{job}/fail"))))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", "https://elsewhere.example.org/"),
        )
        .mount(&server)
        .await;
    Mock::given(path(route("pair")))
        .respond_with(json_answer(400, json!({"error": "invalid_code"})))
        .mount(&server)
        .await;

    let client = client(&server);
    let check = CheckIn {
        app_version: "0.2.0".into(),
        gpu_encoder: None,
        paused: false,
        job: None,
        drives: None,
    };
    assert!(matches!(
        client.check_in(&check).await,
        Err(ApiError::Unauthorized)
    ));
    assert!(matches!(client.source(job).await, Err(ApiError::Gone)));
    assert!(matches!(client.done(job, &[]).await, Err(ApiError::Gone)));
    let out = Output {
        size: 1,
        content_type: "image/jpeg".into(),
        width: 1,
        height: 1,
    };
    match client.output(job, &out).await {
        Err(ApiError::Refused { status: 409, code }) => assert_eq!(code, "quota_exceeded"),
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(
        client.parts(job, &[1]).await,
        Err(ApiError::Unreachable(_))
    ));
    assert!(matches!(
        client.fail(job, Reason::NoSpace, "x").await,
        Err(ApiError::Refused { status: 302, .. })
    ));
    let code = ok(&format!("{}#{TOKEN}", server.uri()));
    match pair(&code).await {
        Err(ApiError::Refused { status: 400, code }) => assert_eq!(code, "invalid_code"),
        other => panic!("unexpected {other:?}"),
    }
    // Nothing was fetched at the redirect's target: only this server saw requests.
}

#[tokio::test]
async fn unreachable_cases() {
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let gone = Client::new(creds(
        &Url::parse(&format!("http://127.0.0.1:{closed}")).unwrap(),
    ));
    let err = gone.source(Uuid::from_u128(5)).await.unwrap_err();
    assert!(matches!(err, ApiError::Unreachable(_)), "{err:?}");

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(1500)))
        .mount(&server)
        .await;
    let slow = Client::with_timeout(
        creds(&Url::parse(&server.uri()).unwrap()),
        Duration::from_millis(200),
    );
    let err = slow.source(Uuid::from_u128(6)).await.unwrap_err();
    assert!(matches!(err, ApiError::Unreachable(_)), "{err:?}");
}

fn all_text(e: &ApiError) -> String {
    format!("{e} {e:?}")
}

fn check() -> CheckIn {
    CheckIn {
        app_version: "0.2.0".into(),
        gpu_encoder: None,
        paused: false,
        job: None,
        drives: None,
    }
}

async fn serving(route: &str, answer: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(format!("/library/transcoder/{route}")))
        .respond_with(answer)
        .expect(1)
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn key_is_never_printed() {
    let credentials = creds(&Url::parse("https://api.example.org").unwrap());
    assert!(!format!("{credentials:?}").contains(KEY));

    let mut errors: Vec<ApiError> = Vec::new();

    let s = serving("check-in", ResponseTemplate::new(503).set_body_string(KEY)).await;
    errors.push(client(&s).check_in(&check()).await.unwrap_err());
    assert!(matches!(errors[0], ApiError::Unreachable(_)));

    let s = serving(
        "check-in",
        json_answer(422, json!({"error": KEY, "echo": KEY})),
    )
    .await;
    errors.push(client(&s).check_in(&check()).await.unwrap_err());

    let s = serving("check-in", json_answer(401, json!({"error": KEY}))).await;
    errors.push(client(&s).check_in(&check()).await.unwrap_err());
    assert!(matches!(errors[2], ApiError::Unauthorized));

    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let dead = Client::new(Credentials {
        server: Url::parse(&format!("http://127.0.0.1:{closed}/o?X-Signature=sig123")).unwrap(),
        key: KEY.into(),
        account: "ana".into(),
    });
    errors.push(dead.source(Uuid::from_u128(1)).await.unwrap_err());

    let s = serving("pair", json_answer(400, json!({"error": TOKEN}))).await;
    let code = ok(&format!("{}#{TOKEN}", s.uri()));
    errors.push(pair(&code).await.unwrap_err());
    assert!(matches!(&errors[4], ApiError::Refused { code, .. } if code.is_empty()));

    for e in &errors {
        let text = all_text(e);
        for secret in [KEY, TOKEN, "sig123", "X-Signature"] {
            assert!(!text.contains(secret), "{text} holds {secret}");
        }
    }
}

#[tokio::test]
async fn refusal_code_is_bounded() {
    let s = serving(
        "check-in",
        json_answer(409, json!({"error": "quota_exceeded"})),
    )
    .await;
    match client(&s).check_in(&check()).await {
        Err(ApiError::Refused { status: 409, code }) => assert_eq!(code, "quota_exceeded"),
        other => panic!("unexpected {other:?}"),
    }
    for bad in [
        KEY.to_string(),
        "x".repeat(10_000),
        "a".repeat(65),
        "Quota".into(),
        "has space".into(),
    ] {
        let s = serving("check-in", json_answer(400, json!({"error": bad}))).await;
        match client(&s).check_in(&check()).await {
            Err(ApiError::Refused { status: 400, code }) => assert_eq!(code, ""),
            other => panic!("unexpected {other:?}"),
        }
    }
    let huge = format!(
        "{{\"error\": \"quota_exceeded\", \"pad\": \"{}\"}}",
        "x".repeat(200_000)
    );
    let s = serving("check-in", ResponseTemplate::new(400).set_body_string(huge)).await;
    assert!(matches!(
        client(&s).check_in(&check()).await,
        Err(ApiError::Refused { status: 400, code }) if code.is_empty()
    ));
}

#[tokio::test]
async fn unknown_kind_still_decodes() {
    let (job, asset, object) = (Uuid::from_u128(7), Uuid::from_u128(8), Uuid::from_u128(9));
    let s = serving(
        "check-in",
        json_answer(
            200,
            json!({"name": "Desk", "cancelled": false, "job": {
                "id": job, "kind": "AUDIO", "recipeName": "R", "settings": {"x": 1},
                "asset": {"id": asset, "name": "a.wav", "size": 3, "contentType": "audio/wav", "objectId": object}
            }}),
        ),
    )
    .await;
    let got = client(&s).check_in(&check()).await.unwrap().job.unwrap();
    assert_eq!(got.kind, Kind::Other);
    assert_eq!(
        (got.id, got.asset.id, got.asset.object_id),
        (job, asset, object)
    );
}

#[tokio::test]
async fn refusal_code_filter_edges() {
    let token = "abcdefghij0123456789";
    let s = serving("pair", json_answer(400, json!({"error": token}))).await;
    let err = pair(&ok(&format!("{}#{token}", s.uri())))
        .await
        .unwrap_err();
    assert!(matches!(&err, ApiError::Refused { status: 400, code } if code.is_empty()));
    assert!(!all_text(&err).contains(token));

    let s = serving("check-in", json_answer(400, json!({"error": ""}))).await;
    assert!(matches!(
        client(&s).check_in(&check()).await,
        Err(ApiError::Refused { code, .. }) if code.is_empty()
    ));

    let longest = "a_1".repeat(21) + "z";
    assert_eq!(longest.len(), 64);
    let s = serving("check-in", json_answer(400, json!({"error": longest}))).await;
    match client(&s).check_in(&check()).await {
        Err(ApiError::Refused { code, .. }) => assert_eq!(code, longest),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn an_answer_that_cannot_be_read_is_unreadable() {
    let job = Uuid::from_u128(7);
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(format!("not json {KEY}")))
        .mount(&server)
        .await;
    let client = client(&server);
    let errors = [
        client.check_in(&check()).await.unwrap_err(),
        client.source(job).await.unwrap_err(),
        client
            .output(
                job,
                &Output {
                    size: 1,
                    content_type: "image/jpeg".into(),
                    width: 1,
                    height: 1,
                },
            )
            .await
            .unwrap_err(),
        client.parts(job, &[1]).await.unwrap_err(),
    ];
    for e in &errors {
        assert!(matches!(e, ApiError::Unreadable), "{e:?}");
        assert!(!all_text(e).contains(KEY));
        assert!(!all_text(e).contains("not json"));
    }
    let code = ok(&format!("{}#{TOKEN}", server.uri()));
    assert!(matches!(pair(&code).await, Err(ApiError::Unreadable)));
}

#[test]
fn metadata_is_keep_unless_it_says_strip() {
    let image = |extra: serde_json::Value| {
        let mut v =
            json!({"maxWidth": 2000, "maxHeight": 2000, "maxBytes": 800000, "format": "WEBP"});
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value::<ImageSettings>(v)
    };
    assert_eq!(image(json!({})).unwrap().metadata, Metadata::Keep);
    assert_eq!(
        image(json!({"metadata": "KEEP"})).unwrap().metadata,
        Metadata::Keep
    );
    assert_eq!(
        image(json!({"metadata": "STRIP"})).unwrap().metadata,
        Metadata::Strip
    );
    let video: VideoSettings = serde_json::from_value(
        json!({"maxWidth": 1920, "maxHeight": 1080, "codec": "H264", "quality": 60, "metadata": "STRIP"}),
    )
    .unwrap();
    assert_eq!(video.metadata, Metadata::Strip);
}

#[tokio::test]
async fn a_check_in_below_the_minimum_is_update_required() {
    let server = serving(
        "check-in",
        json_answer(
            426,
            json!({ "error": "update_required", "minimumVersion": "0.2.0" }),
        ),
    )
    .await;
    let error = client(&server).check_in(&check()).await.unwrap_err();
    assert!(
        matches!(&error, ApiError::Refused { status: 426, code } if code == "update_required"),
        "{error:?}"
    );
    assert!(error.is_update_required());

    for answer in [
        json_answer(426, json!({ "error": "other" })),
        ResponseTemplate::new(426),
        json_answer(400, json!({ "error": "update_required" })),
    ] {
        let server = serving("check-in", answer).await;
        let error = client(&server).check_in(&check()).await.unwrap_err();
        assert!(!error.is_update_required(), "{error:?}");
    }
}
