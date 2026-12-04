use super::{dto::LearningRunState, repository::*};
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
use std::{fmt::Write, time::Duration};
use utoipa::ToSchema;
use uuid::Uuid;

pub const KIND: &str = "handwriting_zh_to_en";
const ENDPOINT: &str = "https://cloud.myscript.com/api/v4.0/iink/recognize";

pub struct InkRecognizer {
    client: reqwest::Client,
    application_key: String,
    hmac_key: String,
}

impl InkRecognizer {
    pub fn from_env() -> Result<Option<Self>, reqwest::Error> {
        let key = |name| {
            std::env::var(name)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let (Some(application_key), Some(hmac_key)) =
            (key("MYSCRIPT_APPLICATION_KEY"), key("MYSCRIPT_HMAC_KEY"))
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(10))
                .build()?,
            application_key,
            hmac_key,
        }))
    }

    async fn recognize(&self, strokes: Vec<Stroke>) -> Result<HandwritingRecognition, AppError> {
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
            .post(ENDPOINT)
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

#[derive(Deserialize, ToSchema)]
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
    if run.question_type != KIND {
        return Err(unavailable());
    }
    let qs = questions(&mut tx, id).await?;
    let q = qs
        .iter()
        .find(|q| q.id == question_id)
        .ok_or_else(unavailable)?;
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
