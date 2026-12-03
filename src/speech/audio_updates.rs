use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, Row};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    error::{AppError, ErrorCode},
    speech::library::dto::DubbingGroup,
};

mod worker;
pub(crate) use worker::run_worker;
pub use worker::sweep;
#[cfg(test)]
pub(crate) use worker::sweep_in;

#[derive(Debug, Serialize, ToSchema)]
pub struct DubbingUpdateSettings {
    pub wait_seconds: i32,
    pub revision: i64,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveDubbingUpdateSettings {
    pub wait_seconds: i32,
    pub base_revision: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DubbingAudioUpdate {
    pub id: Uuid,
    pub group_id: Uuid,
    pub group_name: String,
    pub group_revision: i64,
    pub state: String,
    pub due_at: DateTime<Utc>,
    pub total: i64,
    pub completed: i64,
    pub failed: i64,
    pub skipped: i64,
    pub error_codes: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DubbingAudioUpdates {
    pub updates: Vec<DubbingAudioUpdate>,
}

fn conflict() -> AppError {
    AppError::conflict(
        ErrorCode::RevisionConflict,
        None,
        "任务或设置已变化，请重新载入",
    )
}

pub(crate) async fn enqueue(
    conn: &mut PgConnection,
    actor: Uuid,
    security_version: i64,
    group: Uuid,
    revision: i64,
    groups: (Option<&DubbingGroup>, Option<&DubbingGroup>),
    test_run: Option<&str>,
) -> Result<Uuid, AppError> {
    let (before, after) = groups;
    let global = before.is_some_and(|g| g.is_global) || after.is_some_and(|g| g.is_global);
    let areas = if global {
        vec![
            "word".into(),
            "azure".into(),
            "grammar".into(),
            "meaning".into(),
            "example".into(),
        ]
    } else {
        before
            .into_iter()
            .chain(after)
            .flat_map(|g| g.areas.clone())
            .collect::<Vec<String>>()
    };
    enqueue_areas(
        conn,
        actor,
        security_version,
        (
            group,
            revision,
            after
                .or(before)
                .map(|group| group.name.as_str())
                .unwrap_or("已删除分组"),
        ),
        areas,
        test_run,
    )
    .await
}

// All callers hold the configuration singleton lock. Merge the transitive overlap,
// including areas removed by earlier commits, before restarting the waiting window.
pub(crate) async fn enqueue_areas(
    conn: &mut PgConnection,
    actor: Uuid,
    security_version: i64,
    group: (Uuid, i64, &str),
    mut areas: Vec<String>,
    test_run: Option<&str>,
) -> Result<Uuid, AppError> {
    let (group, revision, name) = group;
    let active = sqlx::query("SELECT id,group_id,areas,baseline_groups FROM speech.dubbing_audio_updates WHERE state IN ('pending','running') AND test_run IS NOT DISTINCT FROM $1 ORDER BY created_at,id FOR UPDATE")
        .bind(test_run).fetch_all(&mut *conn).await.map_err(AppError::internal)?;
    let mut merged = std::collections::BTreeSet::new();
    loop {
        let count = merged.len();
        for row in &active {
            let id: Uuid = row.get("id");
            let previous: Vec<String> = row.get("areas");
            if !merged.contains(&id)
                && (row.get::<Uuid, _>("group_id") == group
                    || previous.iter().any(|area| areas.contains(area)))
            {
                merged.insert(id);
                areas.extend(previous);
            }
        }
        if count == merged.len() {
            break;
        }
    }
    areas.sort();
    areas.dedup();
    let previous: serde_json::Value =
        sqlx::query_scalar("SELECT groups FROM speech.dubbing_groups WHERE singleton")
            .fetch_one(&mut *conn)
            .await
            .map_err(AppError::internal)?;
    let previous: Vec<DubbingGroup> =
        serde_json::from_value(previous).map_err(AppError::internal)?;
    let mut baseline = serde_json::Map::new();
    // Each area keeps its earliest pending baseline. An unknown historical baseline
    // stays null, rather than guessing defaults from a later configuration.
    for row in active
        .iter()
        .filter(|row| merged.contains(&row.get::<Uuid, _>("id")))
    {
        let saved: serde_json::Value = row.get("baseline_groups");
        for area in row.get::<Vec<String>, _>("areas") {
            let previous = saved.get(&area).cloned().unwrap_or(serde_json::Value::Null);
            if previous.is_null() {
                baseline.insert(area, previous);
            } else {
                baseline.entry(area).or_insert(previous);
            }
        }
    }
    // Preserve actual writes and unknown historical terminal outcomes. Pending
    // and cancelled updates must not turn a later rename into an implicit retry.
    let mut predecessors = merged.clone();
    for row in active
        .iter()
        .filter(|row| merged.contains(&row.get::<Uuid, _>("id")))
    {
        let saved: serde_json::Value = row.get("baseline_groups");
        if let Some(value) = saved.get("_applied_updates") {
            predecessors.extend(
                serde_json::from_value::<Vec<Uuid>>(value.clone()).map_err(AppError::internal)?,
            );
        }
    }
    let applied: Vec<Uuid> = sqlx::query_scalar("SELECT DISTINCT update_id FROM speech.dubbing_audio_update_targets WHERE update_id=ANY($1) AND (applied IS TRUE OR (applied IS NULL AND state IN ('completed','skipped'))) ORDER BY update_id")
        .bind(predecessors.into_iter().collect::<Vec<_>>()).fetch_all(&mut *conn).await.map_err(AppError::internal)?;
    if !applied.is_empty() {
        baseline.insert(
            "_applied_updates".into(),
            serde_json::to_value(applied).map_err(AppError::internal)?,
        );
    }
    for area in &areas {
        if !baseline.contains_key(area) {
            let groups = previous
                .iter()
                .filter(|group| group.is_global || group.areas.contains(area))
                .collect::<Vec<_>>();
            baseline.insert(
                area.clone(),
                serde_json::to_value(groups).map_err(AppError::internal)?,
            );
        }
    }
    sqlx::query("UPDATE speech.dubbing_audio_updates SET state='superseded',updated_at=now() WHERE id=ANY($1)")
        .bind(merged.into_iter().collect::<Vec<_>>()).execute(&mut *conn).await.map_err(AppError::internal)?;
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO speech.dubbing_audio_updates(id,group_id,group_revision,areas,created_by_admin_id,security_version,group_name,test_run,baseline_groups,due_at) SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,clock_timestamp()+make_interval(secs=>wait_seconds) FROM speech.dubbing_update_settings WHERE singleton")
        .bind(id).bind(group).bind(revision).bind(areas).bind(actor).bind(security_version).bind(name).bind(test_run).bind(serde_json::Value::Object(baseline))
        .execute(conn).await.map_err(AppError::internal)?;
    Ok(id)
}

pub(crate) fn ensure_audio_only(
    before: &serde_json::Value,
    after: &serde_json::Value,
) -> Result<(), AppError> {
    fn stripped(value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(fields) => serde_json::Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| {
                        (
                            key.clone(),
                            if key == "voice_profile" {
                                {
                                    let protected = value.get("voices").and_then(serde_json::Value::as_array).map(|voices| voices.iter().filter(|voice| {
                                        let side = voice.get("accent").and_then(serde_json::Value::as_str).map(|accent| match accent { "gb" => Some("uk"), "us" => Some("us"), _ => None }).unwrap_or_else(|| voice.get("locale").and_then(serde_json::Value::as_str).and_then(crate::speech::locale::EnglishLocale::parse).and_then(|locale| match locale.accent_group() { crate::speech::locale::AccentGroup::Uk => Some("uk"), crate::speech::locale::AccentGroup::Us => Some("us"), _ => None }));
                                        side.is_none_or(|side| value["dubbing"][side]["mode"] != "inherit")
                                    }).cloned().collect::<Vec<_>>()).unwrap_or_default();
                                    serde_json::json!({"dubbing":value.get("dubbing"),"legacy_dubbing":value.get("legacy_dubbing"),"local_voices":protected})
                                }
                            } else {
                                stripped(value)
                            },
                        )
                    })
                    .collect(),
            ),
            serde_json::Value::Array(items) => items.iter().map(stripped).collect(),
            _ => value.clone(),
        }
    }
    if stripped(before) != stripped(after) {
        return Err(conflict());
    }
    Ok(())
}

pub(crate) fn ensure_audio_profile_only(
    before: &serde_json::Value,
    after: &serde_json::Value,
) -> Result<(), AppError> {
    fn stripped(value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(fields) => serde_json::Value::Object(
                fields
                    .iter()
                    .filter(|(key, _)| {
                        *key != "voice_profile"
                            && *key != "audio_assets"
                            && *key != "source"
                            && *key != "use_spelling"
                    })
                    .map(|(key, value)| (key.clone(), stripped(value)))
                    .collect(),
            ),
            serde_json::Value::Array(items) => items.iter().map(stripped).collect(),
            _ => value.clone(),
        }
    }
    if stripped(before) != stripped(after) {
        return Err(conflict());
    }
    Ok(())
}

pub(crate) fn preserve_audio_profile_fields(
    before: &serde_json::Value,
    after: &mut serde_json::Value,
) {
    match (before, after) {
        (serde_json::Value::Object(before), serde_json::Value::Object(after)) => {
            for key in ["voice_profile", "audio_assets", "source", "use_spelling"] {
                if let Some(value) = before.get(key) {
                    after.entry(key).or_insert_with(|| value.clone());
                }
            }
            if before.contains_key("ipa")
                && before.contains_key("ups")
                && let Some(spelling) = before.get("spelling_speech")
            {
                after
                    .entry("spelling_speech")
                    .or_insert_with(|| spelling.clone());
            }
            for (key, value) in before {
                if let Some(after) = after.get_mut(key) {
                    preserve_audio_profile_fields(value, after);
                }
            }
        }
        (serde_json::Value::Array(before), serde_json::Value::Array(after)) => {
            for (before, after) in before.iter().zip(after.iter_mut()) {
                preserve_audio_profile_fields(before, after);
            }
        }
        _ => {}
    }
}

async fn settings_on(conn: &mut PgConnection) -> Result<DubbingUpdateSettings, AppError> {
    let row = sqlx::query(
        "SELECT wait_seconds,revision FROM speech.dubbing_update_settings WHERE singleton",
    )
    .fetch_one(conn)
    .await
    .map_err(AppError::internal)?;
    Ok(DubbingUpdateSettings {
        wait_seconds: row.get("wait_seconds"),
        revision: row.get("revision"),
    })
}

#[utoipa::path(get,path="/api/v1/admin/speech/audio-update-settings",tag="admin-speech",security(("bearer_auth"=[])),responses((status=200,body=DubbingUpdateSettings),(status=403)))]
pub async fn settings(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    auth: crate::admin::AdminAuth,
) -> Result<axum::Json<DubbingUpdateSettings>, AppError> {
    crate::admin::permissions::load(&state, &auth)
        .await?
        .require("speech.global_dubbing")?;
    Ok(axum::Json(
        settings_on(&mut *state.pool.acquire().await.map_err(AppError::internal)?).await?,
    ))
}

#[utoipa::path(put,path="/api/v1/admin/speech/audio-update-settings",tag="admin-speech",security(("bearer_auth"=[])),request_body=SaveDubbingUpdateSettings,responses((status=200,body=DubbingUpdateSettings),(status=400),(status=403),(status=409)))]
pub async fn save_settings(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    auth: crate::admin::AdminAuth,
    crate::api::ApiJson(input): crate::api::ApiJson<SaveDubbingUpdateSettings>,
) -> Result<axum::Json<DubbingUpdateSettings>, AppError> {
    if !(0..=3600).contains(&input.wait_seconds) {
        return Err(AppError::bad_request(
            ErrorCode::InvalidRequestBody,
            "等待时长必须为 0–3600 秒",
        ));
    }
    let mut tx = state.pool.begin().await.map_err(AppError::internal)?;
    crate::admin::permissions::lock_session(&mut tx, &auth, "speech.global_dubbing").await?;
    if sqlx::query("UPDATE speech.dubbing_update_settings SET wait_seconds=$1,revision=revision+1 WHERE singleton AND revision=$2")
        .bind(input.wait_seconds).bind(input.base_revision).execute(&mut *tx).await.map_err(AppError::internal)?.rows_affected()!=1 { return Err(conflict()); }
    let result = settings_on(&mut tx).await?;
    tx.commit().await.map_err(AppError::internal)?;
    Ok(axum::Json(result))
}

pub async fn list(pool: &PgPool, group: Uuid) -> Result<DubbingAudioUpdates, AppError> {
    list_in(pool, Some(group)).await
}

async fn list_in(pool: &PgPool, group: Option<Uuid>) -> Result<DubbingAudioUpdates, AppError> {
    let rows=sqlx::query("SELECT j.id,j.group_id,j.group_name,j.group_revision,j.state,j.due_at,count(t.id) AS total,count(t.id) FILTER(WHERE t.state='completed') AS completed,count(t.id) FILTER(WHERE t.state='failed') AS failed,count(t.id) FILTER(WHERE t.state='skipped') AS skipped,COALESCE(array_agg(DISTINCT t.error_code) FILTER(WHERE t.error_code IS NOT NULL),'{}') AS error_codes FROM speech.dubbing_audio_updates j LEFT JOIN speech.dubbing_audio_update_targets t ON t.update_id=j.id WHERE ($1::uuid IS NULL OR j.group_id=$1) GROUP BY j.id ORDER BY j.created_at DESC,j.id DESC LIMIT 20")
        .bind(group).fetch_all(pool).await.map_err(AppError::internal)?;
    Ok(DubbingAudioUpdates {
        updates: rows
            .into_iter()
            .map(|r| DubbingAudioUpdate {
                id: r.get("id"),
                group_id: r.get("group_id"),
                group_name: r.get("group_name"),
                group_revision: r.get("group_revision"),
                state: r.get("state"),
                due_at: r.get("due_at"),
                total: r.get("total"),
                completed: r.get("completed"),
                failed: r.get("failed"),
                skipped: r.get("skipped"),
                error_codes: r.get("error_codes"),
            })
            .collect(),
    })
}

#[utoipa::path(get,path="/api/v1/admin/speech/audio-updates",tag="admin-speech",security(("bearer_auth"=[])),responses((status=200,body=DubbingAudioUpdates),(status=403)))]
pub async fn all_updates(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    auth: crate::admin::AdminAuth,
) -> Result<axum::Json<DubbingAudioUpdates>, AppError> {
    crate::admin::permissions::load(&state, &auth)
        .await?
        .require("speech.global_dubbing")?;
    Ok(axum::Json(list_in(&state.pool, None).await?))
}

#[utoipa::path(get,path="/api/v1/admin/speech/groups/{id}/audio-updates",tag="admin-speech",security(("bearer_auth"=[])),params(("id"=Uuid,Path)),responses((status=200,body=DubbingAudioUpdates),(status=403),(status=404)))]
pub async fn get_updates(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    auth: crate::admin::AdminAuth,
    axum::extract::Path(id): axum::extract::Path<Uuid>,
) -> Result<axum::Json<DubbingAudioUpdates>, AppError> {
    crate::admin::permissions::load(&state, &auth)
        .await?
        .require("speech.global_dubbing")?;
    let result = list(&state.pool, id).await?;
    if result.updates.is_empty() {
        let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM speech.dubbing_groups,jsonb_array_elements(groups) g WHERE g->>'id'=$1)").bind(id.to_string()).fetch_one(&state.pool).await.map_err(AppError::internal)?;
        if !exists {
            return Err(AppError::not_found("分组不存在"));
        }
    }
    Ok(axum::Json(result))
}

pub async fn change(
    pool: &PgPool,
    auth: &crate::admin::AdminAuth,
    id: Uuid,
    retry: bool,
) -> Result<(), AppError> {
    let mut tx = pool.begin().await.map_err(AppError::internal)?;
    crate::admin::permissions::lock_session(&mut tx, auth, "speech.global_dubbing").await?;
    // Keep the same lock order as group saves and worker completion.
    sqlx::query("SELECT revision FROM speech.dubbing_groups WHERE singleton FOR UPDATE")
        .fetch_one(&mut *tx)
        .await
        .map_err(AppError::internal)?;
    let row = sqlx::query(
        "SELECT state,group_id FROM speech.dubbing_audio_updates WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(AppError::internal)?
    .ok_or_else(|| AppError::not_found("任务不存在"))?;
    let state: String = row.get("state");
    if retry {
        if !["failed", "partial"].contains(&state.as_str()) {
            return Err(conflict());
        }
        // A no-effect successor must not seal off an earlier real failure.
        // Check the exact failed targets: other areas may share the newer batch.
        let active: bool = sqlx::query_scalar(r#"
            SELECT EXISTS(
                SELECT 1 FROM speech.dubbing_audio_updates newer
                JOIN speech.dubbing_audio_updates current ON current.id=$2
                WHERE (newer.group_id=$1 OR newer.areas && current.areas)
                  AND newer.test_run IS NOT DISTINCT FROM current.test_run
                  AND newer.id<>current.id
                  AND (newer.state IN ('pending','running') OR (
                    (newer.created_at,newer.id)>(current.created_at,current.id)
                    AND NOT (
                      newer.state IN ('completed','superseded') AND NOT EXISTS(
                        SELECT 1 FROM speech.dubbing_audio_update_targets changed
                        JOIN speech.dubbing_audio_update_targets failed
                          ON failed.update_id=current.id AND failed.state='failed'
                         AND (failed.owner_kind,failed.owner_id,failed.target_id,failed.target_path)=
                             (changed.owner_kind,changed.owner_id,changed.target_id,changed.target_path)
                        WHERE changed.update_id=newer.id
                          AND (changed.applied IS TRUE
                            OR (changed.applied IS NULL AND changed.state IN ('completed','skipped'))
                            OR (newer.state='completed' AND changed.error_code IS NOT NULL))
                      )
                    )
                  ))
            )"#).bind(row.get::<Uuid,_>("group_id")).bind(id).fetch_one(&mut *tx).await.map_err(AppError::internal)?;
        if active {
            return Err(conflict());
        }
        sqlx::query("UPDATE speech.dubbing_audio_update_targets SET state='pending',attempts=0,lease_token=NULL,lease_until=NULL,error_code=NULL,retry_at=now() WHERE update_id=$1 AND state='failed'").bind(id).execute(&mut *tx).await.map_err(AppError::internal)?;
        sqlx::query("UPDATE speech.dubbing_audio_updates SET state='running',created_by_admin_id=$2,security_version=$3,updated_at=now() WHERE id=$1").bind(id).bind(auth.subject).bind(auth.security_version).execute(&mut *tx).await.map_err(AppError::internal)?;
    } else {
        if state != "pending" {
            return Err(conflict());
        }
        sqlx::query("UPDATE speech.dubbing_audio_updates SET state='cancelled',updated_at=now() WHERE id=$1").bind(id).execute(&mut *tx).await.map_err(AppError::internal)?;
    }
    tx.commit().await.map_err(AppError::internal)
}

#[utoipa::path(post,path="/api/v1/admin/speech/audio-updates/{id}/cancel",tag="admin-speech",security(("bearer_auth"=[])),params(("id"=Uuid,Path)),responses((status=204),(status=403),(status=404),(status=409)))]
pub async fn cancel(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    auth: crate::admin::AdminAuth,
    axum::extract::Path(id): axum::extract::Path<Uuid>,
) -> Result<axum::http::StatusCode, AppError> {
    change(&state.pool, &auth, id, false).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}
#[utoipa::path(post,path="/api/v1/admin/speech/audio-updates/{id}/retry",tag="admin-speech",security(("bearer_auth"=[])),params(("id"=Uuid,Path)),responses((status=204),(status=403),(status=404),(status=409)))]
pub async fn retry(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    auth: crate::admin::AdminAuth,
    axum::extract::Path(id): axum::extract::Path<Uuid>,
) -> Result<axum::http::StatusCode, AppError> {
    change(&state.pool, &auth, id, true).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod side_protection_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn background_replacement_cannot_mutate_local_side_or_text() {
        let original = json!({"text":"Hello","voice_profile":{"dubbing":{"area":"example","uk":{"mode":"local"},"us":{"mode":"inherit"}},"voices":[{"locale":"en-GB","voice_id":"sonia","rate_percent":-11},{"locale":"en-US","voice_id":"jenny","rate_percent":0}]}});
        let mut inherited = original.clone();
        inherited["voice_profile"]["voices"][1]["rate_percent"] = json!(-20);
        assert!(ensure_audio_only(&original, &inherited).is_ok());
        let mut local = inherited.clone();
        local["voice_profile"]["voices"][0]["rate_percent"] = json!(-25);
        assert!(ensure_audio_only(&original, &local).is_err());
        inherited["text"] = json!("Changed");
        assert!(ensure_audio_only(&original, &inherited).is_err());
    }

    #[test]
    fn foreground_audio_save_allows_voice_profiles_and_assets_but_not_text() {
        let original = json!({
            "text": "Hello",
            "audio_assets": [],
            "synthesis": {"source": "ipa", "ipa": "ipa-value"},
            "voice_profile": {"voices": [{"voice_id": "sonia", "rate_percent": 0}]}
        });
        let mut changed = original.clone();
        changed["voice_profile"]["voices"][0]["rate_percent"] = json!(-20);
        changed["voice_profile"]["voices"][0]["audio_asset_id"] = json!("asset-1");
        changed["audio_assets"] = json!([{"id": "recording-1"}]);
        changed["synthesis"]["source"] = json!("upload");
        assert!(ensure_audio_profile_only(&original, &changed).is_ok());
        changed["text"] = json!("Changed");
        assert!(ensure_audio_profile_only(&original, &changed).is_err());
    }
}
