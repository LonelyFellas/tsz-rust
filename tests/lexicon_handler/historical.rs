use axum::{http::StatusCode, response::IntoResponse};
use http_body_util::BodyExt;
use serde_json::Value;
use tsz_rust::{
    admin::AdminRepository,
    error::{AppError, ErrorCode},
    lexicon::{dto::CreateAdminWordV3Input, handler},
    state::AppState,
};
use uuid::Uuid;

/// Seed a historical V3 entry through its service. HTTP tests use the live router directly.
pub(crate) async fn historical_word(
    state: &AppState,
    bearer: &str,
    key: Uuid,
    value: Value,
) -> (StatusCode, Value) {
    let claims = state.admin_token_manager.parse(bearer).unwrap();
    let admin = AdminRepository::new(state.pool.clone())
        .get_by_id(&claims.subject)
        .await
        .unwrap();
    let result = match serde_json::from_value::<CreateAdminWordV3Input>(value) {
        Ok(input) => handler::historical_fixture_service(state, false)
            .create_v3(
                admin.id,
                admin.is_super_admin(),
                Uuid::now_v7(),
                key,
                input,
                true,
            )
            .await
            .map_err(handler::map_error),
        Err(error) => Err(AppError::unprocessable(
            ErrorCode::InvalidRequestBody,
            error.to_string(),
        )),
    };
    match result {
        Ok(entry) => (StatusCode::CREATED, serde_json::to_value(entry).unwrap()),
        Err(error) => {
            let response = error.into_response();
            let status = response.status();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice(&bytes).unwrap())
        }
    }
}
