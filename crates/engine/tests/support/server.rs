//! The server's public interface, as any client sees it: the calls the
//! end-to-end test needs, each a few lines over one `reqwest` client. Nothing
//! here prints a key, a token or a line of the server's log.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Method;
use serde_json::{Value, json};
use totp_rs::{Algorithm, Secret, TOTP};

/// The seeded tenant every user of the stand-in server belongs to.
const TENANT: &str = "00000000-0000-0000-0000-000000000000";

/// What `scripts/e2e.sh` tells the test.
pub struct Setup {
    pub api: String,
    pub log: PathBuf,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
}

impl Setup {
    pub fn from_env() -> Setup {
        let var = |name: &str| {
            std::env::var(name)
                .unwrap_or_else(|_| panic!("{name} is not set: run the test with scripts/e2e.sh"))
        };
        Setup {
            api: var("LK_E2E_API").trim_end_matches('/').to_owned(),
            log: PathBuf::from(var("LK_E2E_LOG")),
            bucket: var("LK_E2E_BUCKET"),
            access_key_id: var("LK_E2E_ACCESS_KEY_ID"),
            secret_access_key: var("LK_E2E_SECRET_ACCESS_KEY"),
        }
    }
}

pub struct Server {
    http: reqwest::Client,
    setup: Setup,
    token: String,
}

/// The sign-in keys the log holds, oldest first.
fn keys_in(log: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let mut keys = Vec::new();
    for (at, _) in text.match_indices("key=") {
        let key: String = text[at + 4..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if key.len() == 43 {
            keys.push(key);
        }
    }
    keys
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock")
        .as_secs()
}

impl Server {
    /// Signs `email` in with a magic link read from the server's log and a
    /// second factor set up on the spot.
    pub async fn sign_in(setup: Setup, email: &str) -> Server {
        let http = reqwest::Client::new();
        let mut server = Server {
            http,
            setup,
            token: String::new(),
        };
        let seen = keys_in(&server.setup.log).len();
        let (status, _) = server
            .send(
                Method::POST,
                "/auth/magic-links",
                Some(json!({ "email": email })),
            )
            .await;
        assert_eq!(status, 202, "request a link");
        let mut key = None;
        for _ in 0..100 {
            let keys = keys_in(&server.setup.log);
            if keys.len() > seen {
                key = keys.last().cloned();
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let key = key.expect("the sign-in link to be logged");
        let (status, session) = server
            .send(
                Method::POST,
                "/auth/sessions",
                Some(json!({ "key": key, "tenantId": TENANT })),
            )
            .await;
        assert_eq!(status, 201, "create the session");
        server.token = session["accessToken"].as_str().expect("a token").to_owned();
        let (status, setup) = server
            .send(Method::POST, "/auth/mfa/totp/setup", None)
            .await;
        assert_eq!(status, 200, "set up the second factor");
        let secret = Secret::Encoded(setup["secret"].as_str().expect("a secret").to_owned())
            .to_bytes()
            .expect("a base32 secret");
        let totp = TOTP::new_unchecked(Algorithm::SHA1, 6, 1, 30, secret);
        // A step behind: the server accepts a step either side, and this one
        // is never the step of a code it has already seen.
        let code = totp.generate(now() - 30);
        let (status, signed_in) = server
            .send(
                Method::POST,
                "/auth/mfa/totp/confirm",
                Some(json!({ "code": code })),
            )
            .await;
        assert_eq!(status, 200, "confirm the second factor");
        assert_eq!(signed_in["mfa"], true);
        server.token = signed_in["accessToken"]
            .as_str()
            .expect("a token")
            .to_owned();
        server
    }

    pub fn api(&self) -> &str {
        &self.setup.api
    }

    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut request = self
            .http
            .request(method.clone(), format!("{}{path}", self.setup.api));
        if !self.token.is_empty() {
            request = request.bearer_auth(&self.token);
        }
        // The server wants a JSON body on every call that changes something.
        match body {
            Some(body) => request = request.json(&body),
            None if method != Method::GET => request = request.json(&json!({})),
            None => {}
        }
        let response = request.send().await.expect("the server to answer");
        let status = response.status().as_u16();
        let bytes = response.bytes().await.expect("a body");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// A call that must answer `want`; the answer's body.
    async fn ok(&self, want: u16, method: Method, path: &str, body: Option<Value>) -> Value {
        let (status, answer) = self.send(method.clone(), path, body).await;
        assert_eq!(
            status, want,
            "{method} {path}: the error is {}",
            answer["error"]
        );
        answer
    }

    fn id_of(answer: &Value, name: &str) -> String {
        answer[name]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("no {name} in the answer"))
            .to_owned()
    }

    /// An R2 location on the stand-in bucket; its id.
    pub async fn location(&self, name: &str, prefix: &str) -> String {
        let body = json!({
            "name": name, "driver": "R2", "purpose": "DISTRIBUTION",
            "config": {
                "accountId": "0123456789abcdef0123456789abcdef",
                "bucket": self.setup.bucket,
                "prefix": prefix,
            },
            "credentials": {
                "accessKeyId": self.setup.access_key_id,
                "secretAccessKey": self.setup.secret_access_key,
            },
            "maxStorageBytes": 1_000_000_000u64, "defaultStorageBytes": 1_000_000_000u64,
        });
        let answer = self
            .ok(201, Method::POST, "/storage/locations", Some(body))
            .await;
        Self::id_of(&answer, "location")
    }

    /// Sets the library's two default stores: where originals go, and where
    /// the pictures (`THUMB`, `PREVIEW`, `SCRUB`) go, an R2 store. The server
    /// refuses every upload, 409 `stores_not_set`, until both are set.
    pub async fn default_stores(&self, originals: &str, variants: &str) {
        let body = json!({ "originalsLocationId": originals, "variantsLocationId": variants });
        self.ok(200, Method::PUT, "/library/default-locations", Some(body))
            .await;
    }

    /// A root directory; its id.
    pub async fn root(&self, name: &str) -> String {
        let body = json!({ "name": name });
        let answer = self
            .ok(201, Method::POST, "/library/directories", Some(body))
            .await;
        Self::id_of(&answer, "directory")
    }

    /// Uploads `file` as an asset of `directory`, stored at `location`; the
    /// asset's id.
    pub async fn upload(
        &self,
        directory: &str,
        location: &str,
        name: &str,
        content_type: &str,
        file: &Path,
    ) -> String {
        let bytes = std::fs::read(file).expect("the file to upload");
        let body = json!({
            "directoryId": directory, "locationId": location, "name": name,
            "size": bytes.len(), "contentType": content_type,
        });
        let answer = self
            .ok(201, Method::POST, "/library/assets", Some(body))
            .await;
        let asset = Self::id_of(&answer, "asset");
        let plan = &answer["upload"];
        let mut put = self
            .http
            .put(plan["url"].as_str().expect("an upload address"));
        for (header, value) in plan["headers"].as_object().into_iter().flatten() {
            put = put.header(header, value.as_str().expect("a header value"));
        }
        let response = put.body(bytes).send().await.expect("the bucket to answer");
        assert_eq!(response.status().as_u16(), 200, "put the bytes");
        self.ok(
            200,
            Method::POST,
            &format!("/library/assets/{asset}/confirm"),
            Some(json!({})),
        )
        .await;
        asset
    }

    /// A recipe from `json`; its id.
    pub async fn recipe(&self, json: Value) -> String {
        let answer = self
            .ok(201, Method::POST, "/library/recipes", Some(json))
            .await;
        Self::id_of(&answer, "recipe")
    }

    /// Attaches `recipe` to `directory`, its renditions stored at `location`.
    pub async fn attach(&self, directory: &str, recipe: &str, location: &str) {
        self.ok(
            200,
            Method::PUT,
            &format!("/library/directories/{directory}/recipes/{recipe}"),
            Some(json!({ "locationId": location })),
        )
        .await;
    }

    /// Adds a transcoder; its id and its pairing token.
    pub async fn transcoder(&self, name: &str) -> (String, String) {
        let body = json!({ "name": name, "shared": false });
        let answer = self
            .ok(201, Method::POST, "/library/transcoders", Some(body))
            .await;
        let token = answer["pairing"]["token"].as_str().expect("a token");
        (Self::id_of(&answer, "transcoder"), token.to_owned())
    }

    /// Queues what is missing beneath `directory` for `transcoder`; how many.
    pub async fn press(&self, directory: &str, transcoder: &str) -> u64 {
        let answer = self
            .ok(
                200,
                Method::POST,
                &format!("/library/directories/{directory}/transcode"),
                Some(json!({ "transcoderId": transcoder })),
            )
            .await;
        answer["queued"].as_u64().expect("a count")
    }

    /// What a press beneath `directory` would queue, and the pairs found not
    /// supported: `{ "missing": { "images", "videos" }, "unsupported" }`.
    pub async fn missing(&self, directory: &str) -> Value {
        self.ok(
            200,
            Method::GET,
            &format!("/library/directories/{directory}/transcode"),
            None,
        )
        .await
    }

    pub async fn variants(&self, asset: &str) -> Vec<Value> {
        let answer = self
            .ok(
                200,
                Method::GET,
                &format!("/library/assets/{asset}/variants"),
                None,
            )
            .await;
        answer["variants"].as_array().cloned().unwrap_or_default()
    }

    /// The bytes of a variant, through its signed address.
    pub async fn download(&self, variant: &str) -> Vec<u8> {
        let answer = self
            .ok(
                200,
                Method::GET,
                &format!("/library/variants/{variant}/download"),
                None,
            )
            .await;
        let response = self
            .http
            .get(answer["url"].as_str().expect("a download address"))
            .send()
            .await
            .expect("the bucket to answer");
        assert_eq!(response.status().as_u16(), 200, "get the variant");
        response.bytes().await.expect("the bytes").to_vec()
    }

    /// One page of `transcoder`'s jobs in `state` (WAITING, RUNNING, FAILED
    /// or DONE), as people see them.
    pub async fn jobs(&self, transcoder: &str, state: &str) -> Vec<Value> {
        let answer = self
            .ok(
                200,
                Method::GET,
                &format!("/library/transcoders/{transcoder}/jobs?state={state}"),
                None,
            )
            .await;
        answer["jobs"].as_array().cloned().unwrap_or_default()
    }

    /// Cancels a job, as a person does from the queue.
    pub async fn cancel_job(&self, job: &str) {
        self.ok(204, Method::DELETE, &format!("/library/jobs/{job}"), None)
            .await;
    }

    pub async fn transcoders(&self) -> Vec<Value> {
        let answer = self
            .ok(200, Method::GET, "/library/transcoders", None)
            .await;
        answer["transcoders"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }
}
