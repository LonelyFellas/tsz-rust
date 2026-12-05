use super::{dto::LearningRunState, question::AnswerSnapshot, repository::*};
use crate::{
    api::{ApiJson, ApiPath},
    auth::extract::AuthUser,
    error::{AppError, ErrorCode},
    state::AppState,
};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, header},
};
use deadpool_redis::redis::Script;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha512;
use std::{fmt::Write, net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};
use utoipa::ToSchema;
use uuid::Uuid;

pub const KIND: &str = "handwriting_zh_to_en";
const ENDPOINT: &str = "https://cloud.myscript.com/api/v4.0/iink/recognize";

pub struct InkRecognizer {
    engine: Engine,
}

enum Engine {
    MyScript(MyScript),
    MlKit {
        worker: MlKitWorker,
        fallback: Option<MyScript>,
    },
}

impl InkRecognizer {
    pub fn from_env() -> anyhow::Result<Option<Self>> {
        let setting = |name| {
            std::env::var(name)
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let myscript = || match (
            setting("MYSCRIPT_APPLICATION_KEY"),
            setting("MYSCRIPT_HMAC_KEY"),
        ) {
            (Some(application_key), Some(hmac_key)) => {
                MyScript::new(application_key, hmac_key).map(Some)
            }
            _ => Ok(None),
        };
        Self::configure(
            setting("HANDWRITING_ENGINE")
                .as_deref()
                .unwrap_or("myscript"),
            setting("HANDWRITING_MLKIT_ADDR").as_deref(),
            setting("HANDWRITING_MLKIT_FALLBACK").as_deref(),
            myscript,
        )
    }

    fn configure(
        engine: &str,
        addr: Option<&str>,
        fallback: Option<&str>,
        myscript: impl FnOnce() -> anyhow::Result<Option<MyScript>>,
    ) -> anyhow::Result<Option<Self>> {
        let engine = match engine {
            "myscript" => {
                return Ok(myscript()?.map(|service| Self {
                    engine: Engine::MyScript(service),
                }));
            }
            "mlkit" => {
                let addr = addr.and_then(|value| value.parse().ok()).ok_or_else(|| {
                    anyhow::anyhow!("HANDWRITING_MLKIT_ADDR must be a socket address")
                })?;
                let worker = MlKitWorker::new(addr)?;
                let fallback = match fallback {
                    None | Some("none") => None,
                    Some("myscript") => Some(myscript()?.ok_or_else(|| {
                        anyhow::anyhow!(
                            "HANDWRITING_MLKIT_FALLBACK=myscript requires both MyScript keys"
                        )
                    })?),
                    Some(_) => anyhow::bail!("invalid HANDWRITING_MLKIT_FALLBACK"),
                };
                Engine::MlKit { worker, fallback }
            }
            _ => anyhow::bail!("invalid HANDWRITING_ENGINE"),
        };
        Ok(Some(Self { engine }))
    }

    async fn recognize(&self, strokes: Vec<Stroke>) -> Result<HandwritingRecognition, AppError> {
        match &self.engine {
            Engine::MyScript(service) => service.recognize(strokes, Duration::from_secs(10)).await,
            Engine::MlKit { worker, fallback } => match worker.recognize(&strokes).await {
                Err(_) if let Some(service) = fallback => {
                    service.recognize(strokes, Duration::from_secs(7)).await
                }
                result => result,
            },
        }
    }
}

struct MlKitWorker {
    addr: SocketAddr,
    timeout: Duration,
}

impl MlKitWorker {
    fn new(addr: SocketAddr) -> anyhow::Result<Self> {
        anyhow::ensure!(
            addr.ip().is_loopback() && addr.port() != 0,
            "HANDWRITING_MLKIT_ADDR must use a loopback address and nonzero port"
        );
        Ok(Self {
            addr,
            timeout: Duration::from_secs(3),
        })
    }

    async fn recognize(&self, strokes: &[Stroke]) -> Result<HandwritingRecognition, AppError> {
        let strokes: Vec<Vec<_>> = strokes
            .iter()
            .map(|stroke| {
                stroke
                    .x
                    .iter()
                    .zip(&stroke.y)
                    .zip(&stroke.t)
                    .map(|((&x, &y), &t)| InkPoint { x, y, t })
                    .collect()
            })
            .collect();
        let mut request =
            serde_json::to_vec(&MlKitRequest { strokes }).map_err(AppError::internal)?;
        request.push(b'\n');

        let response = tokio::time::timeout(self.timeout, self.exchange(&request))
            .await
            .map_err(|_| service_unavailable())??;

        let result: MlKitResponse =
            serde_json::from_slice(&response).map_err(|_| service_unavailable())?;
        match result {
            MlKitResponse {
                ok: true,
                text: Some(text),
            } => Ok(HandwritingRecognition {
                text: text.trim().to_owned(),
            }),
            _ => Err(service_unavailable()),
        }
    }

    async fn exchange(&self, request: &[u8]) -> Result<Vec<u8>, AppError> {
        const MAX_RESPONSE_BYTES: usize = 4096;
        let mut connection = TcpStream::connect(self.addr)
            .await
            .map_err(|_| service_unavailable())?;
        connection
            .write_all(request)
            .await
            .map_err(|_| service_unavailable())?;

        let mut reader = BufReader::new(connection).take((MAX_RESPONSE_BYTES + 1) as u64);
        let mut response = Vec::new();
        reader
            .read_until(b'\n', &mut response)
            .await
            .map_err(|_| service_unavailable())?;
        if response.len() > MAX_RESPONSE_BYTES || !response.ends_with(b"\n") {
            return Err(service_unavailable());
        }
        Ok(response)
    }
}

#[derive(Serialize)]
struct MlKitRequest {
    strokes: Vec<Vec<InkPoint>>,
}

#[derive(Deserialize)]
struct MlKitResponse {
    ok: bool,
    text: Option<String>,
}

struct MyScript {
    client: reqwest::Client,
    endpoint: reqwest::Url,
    application_key: String,
    hmac_key: String,
}

impl MyScript {
    fn new(application_key: String, hmac_key: String) -> anyhow::Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            endpoint: ENDPOINT.parse()?,
            application_key,
            hmac_key,
        })
    }

    async fn recognize(
        &self,
        strokes: Vec<Stroke>,
        timeout: Duration,
    ) -> Result<HandwritingRecognition, AppError> {
        let body = serde_json::to_vec(&serde_json::json!({
            "contentType": "Text",
            "scaleX": 0.264583,
            "scaleY": 0.264583,
            "configuration": {
                "lang": "en_US",
                "export": { "jiix": { "text": { "words": true }, "strokes": false } }
            },
            "strokes": strokes,
        }))
        .map_err(AppError::internal)?;
        let mut mac = Hmac::<Sha512>::new_from_slice(
            format!("{}{}", self.application_key, self.hmac_key).as_bytes(),
        )
        .expect("HMAC accepts any key length");
        mac.update(&body);
        let mut signature = String::with_capacity(128);
        for byte in mac.finalize().into_bytes() {
            write!(&mut signature, "{byte:02x}").expect("writing to a String cannot fail");
        }
        let result = self
            .client
            .post(self.endpoint.clone())
            .timeout(timeout)
            .header(
                header::ACCEPT,
                "application/vnd.myscript.jiix, application/json",
            )
            .header(header::CONTENT_TYPE, "application/json")
            .header("applicationKey", &self.application_key)
            .header("hmac", signature)
            .body(body)
            .send()
            .await
            .map_err(|_| service_unavailable())?
            .error_for_status()
            .map_err(|_| service_unavailable())?;
        let body = result.bytes().await.map_err(|_| service_unavailable())?;
        let result: RecognitionLabel =
            serde_json::from_slice(&body).map_err(|_| service_unavailable())?;
        Ok(HandwritingRecognition {
            text: result.label.trim().to_owned(),
        })
    }
}

#[derive(Deserialize)]
struct RecognitionLabel {
    #[serde(default)]
    label: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RecognizeHandwriting {
    pub strokes: Vec<Vec<InkPoint>>,
}

#[derive(Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct InkPoint {
    pub x: f32,
    pub y: f32,
    pub t: u32,
}

#[derive(Serialize, ToSchema)]
pub struct HandwritingRecognition {
    pub text: String,
}

#[derive(Serialize)]
struct Stroke {
    x: Vec<f32>,
    y: Vec<f32>,
    t: Vec<u32>,
}

fn normalize_ink(input: RecognizeHandwriting) -> Result<Vec<Stroke>, AppError> {
    let point_count: usize = input.strokes.iter().map(Vec::len).sum();
    if !(2..=4096).contains(&point_count)
        || input.strokes.len() > 128
        || !input.strokes.iter().any(|p| p.len() > 1)
    {
        return Err(invalid("请在白板上写下一个答案"));
    }
    let first = input
        .strokes
        .first()
        .and_then(|p| p.first())
        .ok_or_else(|| invalid("笔迹无效"))?
        .t;
    let mut last = None::<u32>;
    input
        .strokes
        .into_iter()
        .map(|path| {
            if path.is_empty() {
                return Err(invalid("笔迹无效"));
            }
            let mut stroke = Stroke {
                x: Vec::with_capacity(path.len()),
                y: Vec::with_capacity(path.len()),
                t: Vec::with_capacity(path.len()),
            };
            for point in path {
                if !(0.0..=8192.0).contains(&point.x) || !(0.0..=8192.0).contains(&point.y) {
                    return Err(invalid("笔迹坐标无效"));
                }
                let time = point.t.saturating_sub(first).max(last.map_or(0, |v| v + 1));
                if time > i32::MAX as u32 {
                    return Err(invalid("笔迹时间无效"));
                }
                stroke.x.push(point.x);
                stroke.y.push(point.y);
                stroke.t.push(time);
                last = Some(time);
            }
            Ok(stroke)
        })
        .collect()
}

fn service_unavailable() -> AppError {
    AppError::unavailable(ErrorCode::ServiceUnavailable, "暂时无法识别笔迹，请重试")
}

pub fn supported(headers: &HeaderMap) -> bool {
    headers
        .get("x-tsz-learning-capabilities")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|s| s.trim() == "handwriting-v1"))
}

pub fn require_service(state: &AppState, question_type: Option<&str>) -> Result<(), AppError> {
    if question_type == Some(KIND) && state.handwriting.is_none() {
        return Err(service_unavailable());
    }
    Ok(())
}

async fn authorize(
    state: &AppState,
    auth: &AuthUser,
    id: Uuid,
    question_id: Uuid,
) -> Result<(), AppError> {
    let task_id = run_task(&state.pool, auth, id).await?;
    let lists = task_lists(&state.pool, auth, task_id).await?;
    let mut tx = begin(&state.pool, auth, &lists).await?;
    let task = task(&mut tx, auth, task_id).await?;
    let run = run(&mut tx, auth, id).await?;
    if !matches!(
        run.question_type.as_str(),
        KIND | "spelling_zh_to_en" | crate::question_bank::learning::CHOICE
    ) {
        return Err(unavailable());
    }
    let qs = questions(&mut tx, id).await?;
    let q = qs
        .iter()
        .find(|q| q.id == question_id)
        .ok_or_else(unavailable)?;
    let snapshot: AnswerSnapshot =
        serde_json::from_value(q.answer_snapshot.clone()).map_err(AppError::internal)?;
    if snapshot.choice.is_some() {
        return Err(unavailable());
    }
    let answered = answers(&mut tx, id).await?;
    let access = sources_for_questions(&mut tx, auth, &lists, &run, &qs).await?;
    let view = run_view(&mut tx, &run, &qs, &access).await?;
    if view.state != LearningRunState::Active
        || task.state != super::dto::LearningTaskState::Active
        || answered.contains_key(&question_id)
        || !access.can_practice(q)
        || (run.practice_mode.is_some()
            && qs
                .iter()
                .find(|item| !answered.contains_key(&item.id))
                .is_none_or(|item| item.id != question_id))
    {
        return Err(unavailable());
    }
    tx.commit().await.map_err(AppError::internal)
}

async fn reserve(state: &AppState, user: Uuid) -> Result<(), AppError> {
    let mut redis = state.redis.get().await.map_err(|_| service_unavailable())?;
    let retry_after: u64 = Script::new(
        "if tonumber(redis.call('GET', KEYS[1]) or '0') >= 30 then
           return math.max(redis.call('TTL', KEYS[1]), 1)
         end
         if redis.call('INCR', KEYS[1]) == 1 then redis.call('EXPIRE', KEYS[1], 60) end
         return 0",
    )
    .key(format!(
        "{}learning:handwriting:{user}",
        state.login_throttle_prefix
    ))
    .invoke_async(&mut redis)
    .await
    .map_err(|_| service_unavailable())?;
    if retry_after > 0 {
        return Err(AppError::rate_limited(
            ErrorCode::HandwritingRateLimited,
            "笔迹识别过于频繁，请稍后重试",
        )
        .with_retry_after(retry_after));
    }
    Ok(())
}

#[utoipa::path(post,path="/api/v1/me/learning-runs/{id}/questions/{question_id}/handwriting",tag="learning_tasks",
    security(("bearer_auth"=[])),params(("id"=Uuid,Path),("question_id"=Uuid,Path)),
    request_body=RecognizeHandwriting,
    responses((status=200,body=HandwritingRecognition),(status=400),(status=401),(status=403),(status=404),(status=409),(status=413),(status=422),(status=429),(status=503)))]
pub async fn recognize(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiPath((id, question_id)): ApiPath<(Uuid, Uuid)>,
    ApiJson(input): ApiJson<RecognizeHandwriting>,
) -> Result<(HeaderMap, Json<HandwritingRecognition>), AppError> {
    authorize(&state, &auth, id, question_id).await?;
    let recognizer = state.handwriting.as_ref().ok_or_else(service_unavailable)?;
    let strokes = normalize_ink(input)?;
    reserve(&state, auth.subject).await?;
    let result = recognizer.recognize(strokes).await?;
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, "private, no-store".parse().unwrap());
    Ok((headers, Json(result)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ink_accepts_multiple_pen_strokes_and_normalizes_order() {
        let ink: RecognizeHandwriting = serde_json::from_value(serde_json::json!({
            "strokes": [
                [{"x":1,"y":2,"t":100}, {"x":1,"y":20,"t":100}],
                [{"x":1,"y":1,"t":120}]
            ]
        }))
        .unwrap();
        let output = serde_json::to_value(normalize_ink(ink).unwrap()).unwrap();
        assert_eq!(output[0]["t"], serde_json::json!([0, 1]));
        assert_eq!(output[1]["t"], serde_json::json!([20]));
    }

    #[tokio::test]
    async fn mlkit_sends_only_normalized_ink_and_uses_the_returned_text() {
        use tokio::{
            io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
            net::TcpListener,
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let worker = MlKitWorker::new(listener.local_addr().unwrap()).unwrap();
        let server = tokio::spawn(async move {
            let (connection, _) = listener.accept().await.unwrap();
            let mut connection = BufReader::new(connection);
            let mut request = String::new();
            connection.read_line(&mut request).await.unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&request).unwrap(),
                serde_json::json!({"strokes": [[
                    {"x": 10.0, "y": 10.0, "t": 0}, {"x": 15.0, "y": 25.0, "t": 42}
                ]]}),
            );
            connection
                .write_all(b"{\"ok\":true,\"text\":\" aple \"}\n")
                .await
                .unwrap();
        });
        let strokes = normalize_ink(
            serde_json::from_value(serde_json::json!({"strokes": [[
                {"x": 10, "y": 10, "t": 100}, {"x": 15, "y": 25, "t": 142}
            ]]}))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(worker.recognize(&strokes).await.unwrap().text, "aple");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn mlkit_falls_back_on_timeout_only_when_configured() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use tokio::net::TcpListener;

        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", upstream.local_addr().unwrap())
            .parse()
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&calls);
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(
                move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                    let observed = Arc::clone(&observed);
                    async move {
                        assert_eq!(headers["applicationKey"], "test-key");
                        assert!(headers.contains_key("hmac"));
                        assert_eq!(body["configuration"]["lang"], "en_US");
                        assert_eq!(body["strokes"][0]["t"], serde_json::json!([0, 42]));
                        observed.fetch_add(1, Ordering::Relaxed);
                        Json(serde_json::json!({ "label": "aple" }))
                    }
                },
            ),
        );
        let http = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut first, _) = listener.accept().await.unwrap();
            first
                .write_all(b"{\"ok\":true,\"text\":\"\"}\n")
                .await
                .unwrap();
            let (second, _) = listener.accept().await.unwrap();
            let (third, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
            drop((second, third));
        });

        let strokes = || {
            vec![Stroke {
                x: vec![10.0, 15.0],
                y: vec![10.0, 25.0],
                t: vec![0, 42],
            }]
        };
        let worker = || MlKitWorker {
            addr,
            timeout: Duration::from_millis(200),
        };
        let enabled = InkRecognizer {
            engine: Engine::MlKit {
                worker: worker(),
                fallback: Some(MyScript {
                    client: reqwest::Client::builder().no_proxy().build().unwrap(),
                    endpoint,
                    application_key: "test-key".into(),
                    hmac_key: "test-secret".into(),
                }),
            },
        };
        assert_eq!(enabled.recognize(strokes()).await.unwrap().text, "");
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(enabled.recognize(strokes()).await.unwrap().text, "aple");
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        let private_only = InkRecognizer {
            engine: Engine::MlKit {
                worker: worker(),
                fallback: None,
            },
        };
        let Err(error) = private_only.recognize(strokes()).await else {
            panic!("an unresponsive worker must fail without fallback");
        };
        assert_eq!(
            error.status_code(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        server.abort();
        http.abort();
    }

    #[test]
    fn mlkit_requires_private_address_and_explicit_fallback_credentials() {
        assert!(
            InkRecognizer::configure("myscript", None, None, || Ok(None))
                .unwrap()
                .is_none()
        );
        assert!(
            InkRecognizer::configure("mlkit", Some("0.0.0.0:8765"), None, || Ok(None)).is_err()
        );
        assert!(
            InkRecognizer::configure("mlkit", Some("127.0.0.1:8765"), Some("myscript"), || Ok(
                None
            ))
            .is_err()
        );
        assert!(
            InkRecognizer::configure("mlkit", Some("[::1]:8765"), None, || panic!(
                "no MyScript config needed"
            ))
            .unwrap()
            .is_some()
        );
    }

    #[test]
    fn raw_answers_and_invalid_points_are_rejected_as_input() {
        let invalid_answer = serde_json::json!({"strokes": [], "answer": "apple"});
        assert!(serde_json::from_value::<RecognizeHandwriting>(invalid_answer).is_err());
        let invalid_point: RecognizeHandwriting = serde_json::from_value(serde_json::json!({
            "strokes": [[{"x":1,"y":2,"t":100}, {"x":-1,"y":20,"t":100}]]
        }))
        .unwrap();
        assert!(normalize_ink(invalid_point).is_err());
    }
}
