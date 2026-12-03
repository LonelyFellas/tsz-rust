use super::*;
use uuid::Uuid;

async fn require_lifecycle_v3_capabilities(
    state: &AppState,
    entry_ids: &[Uuid],
) -> Result<(), AppError> {
    service(state)
        .lifecycle_requires_v3(entry_ids)
        .await
        .map_err(map_error)?;
    if !state.smart_lexicon_v3_flags.read
        || !state.smart_lexicon_v3_flags.edit
        || !state.smart_lexicon_v3_flags.projection
    {
        return Err(v3_storage_unavailable());
    }
    Ok(())
}

fn lifecycle_v3_capabilities_enabled(state: &AppState) -> bool {
    state.smart_lexicon_v3_flags.read
        && state.smart_lexicon_v3_flags.edit
        && state.smart_lexicon_v3_flags.projection
}

#[utoipa::path(
    post,
    path = "/api/v1/admin/lexicon/entries/archive-impact",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    request_body = EntryArchiveImpactInput,
    responses(
        (status = 200, description = "归档前有效词表及可能受影响的未结束练习数量；仅提供统计，不披露私密内容", body = EntryArchiveImpact),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "无归档权限或无所选词条的操作权限"),
        (status = 404, description = "词条不存在"),
        (status = 409, description = "词条版本已变化"),
        (status = 422, description = "entries 或版本非法"),
        (status = 503, description = "V3 能力未开启")
    )
)]
pub async fn archive_impact(
    State(state): State<AppState>,
    auth: AdminAuth,
    ApiJson(input): ApiJson<EntryArchiveImpactInput>,
) -> Result<Json<EntryArchiveImpact>, AppError> {
    let admin = require_active_admin(&state, &auth).await?;
    let ids: Vec<_> = input.entries.iter().map(|target| target.id).collect();
    require_lifecycle_v3_capabilities(&state, &ids).await?;
    Ok(Json(
        service(&state)
            .archive_impact(admin.id, input)
            .await
            .map_err(map_error)?,
    ))
}

#[utoipa::path(
    delete,
    path = "/api/v1/admin/lexicon/entries/{id}",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(EntryPath),
    request_body = DeleteDraftInput,
    responses(
        (status = 204, description = "从未发布的草稿（含已移入垃圾桶的）已永久删除并释放词头"),
        (status = 400, description = "路径非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用或必须先改密；或普通管理员删除他人创建的词条"),
        (status = 404, description = "词条不存在"),
        (status = 409, description = "revision 冲突，或词条已有发布历史/被其他草稿引用"),
        (status = 422, description = "base_revision 取值非法")
    )
)]
pub async fn delete_draft(
    State(state): State<AppState>,
    auth: AdminAuth,
    Extension(request_id): Extension<RequestId>,
    ApiPath(path): ApiPath<EntryPath>,
    ApiJson(input): ApiJson<DeleteDraftInput>,
) -> Result<StatusCode, AppError> {
    let admin = require_active_admin(&state, &auth).await?;
    require_lifecycle_v3_capabilities(&state, &[path.id]).await?;
    let is_super_admin = admin.is_super_admin();
    service(&state)
        .delete_draft(
            admin.id,
            request_id.as_uuid(),
            path.id,
            input,
            lifecycle_v3_capabilities_enabled(&state),
            is_super_admin,
        )
        .await
        .map_err(map_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/v1/admin/lexicon/entries/{id}/archive",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(EntryPath, ("Idempotency-Key" = Uuid, Header, description = "归档命令幂等键（UUID）"), ("X-TSZ-Spelling-Markup" = Option<String>, Header, description = "v1 返回拼写标注；缺省或未知值返回旧客户端兼容视图，不改变存储与幂等命令。", example = "v1"), ("X-TSZ-Spelling-Speech" = Option<String>, Header, description = "v1 返回独立拼写试听配置；缺省或未知值省略该字段，不改变存储。", example = "v1"), ("X-TSZ-Spelling-Accent-Content" = Option<String>, Header, description = "v1 返回 spelling_speech.content_by_accent；缺省时返回旧客户端兼容视图。", example = "v1"), ("X-TSZ-Phoneme-Speech" = Option<String>, Header, description = "v1 返回各口音 IPA/UPS 独立停顿与音色配置；缺省或未知值省略配置，不改变存储。", example = "v1"), ("X-TSZ-Reading-Spelling-Speech" = Option<String>, Header, description = "v1 返回逐读法和口音的拼写配音及对应能力；省略时兼容旧客户端。", example = "v1"), ("X-TSZ-Voice-Models" = Option<String>, Header, description = "v1 支持已验证模型；旧读取隐藏模型配置并保护旧写"), ("X-TSZ-Voice-Versions" = Option<String>, Header, description = "v1 返回命名版本；v2 另返回正式音频引用。与 X-TSZ-Voice-Locales:v1 组合支持原生英语地区及补充音频；旧客户端读取兼容视图并拒绝有损保存。 v5 为旧整份多选推荐模型；v6 使用逐侧继承/独立、推荐来源数组、发音来源及归属；旧客户端读取兼容视图并保护旧写。", example = "v1"), ("X-TSZ-Sentence-Formatting" = Option<String>, Header, description = "v1 返回完整句子格式；缺省或未知值隐藏新增格式，并拒绝可能覆盖已有格式的旧保存。", example = "v1"), ("X-TSZ-Form-Contents" = Option<String>, Header, description = "v1 使用 shared_v1 共享内容及绑定协议；无法无损展开时旧客户端收到 409 form_contents_client_upgrade_required。", example = "v1"), ("X-TSZ-Form-Content-Reassignment" = Option<String>, Header, description = "v1 且共享内容已启用时返回 form_content_reassignment 能力；缺省或未知值省略该字段，兼容旧页面。", example = "v1"), ("X-TSZ-Multiple-Spellings" = Option<String>, Header, description = "v1 支持英美独立有序拼写列表并返回 multiple_form_spellings 能力；含多条格式的读取及写入要求此请求头。", example = "v1")),
    request_body = EntryLifecycleInput,
    responses(
        (status = 200, description = "词条已归档且 publication 历史保持不变", body = AdminWordV3Envelope),
        (status = 400, description = "路径、header 或 JSON 非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用、必须先改密，或非超管操作他人的未发布草稿"),
        (status = 404, description = "词条不存在"),
        (status = 409, description = "revision、幂等键或当前入站引用冲突"),
        (status = 422, description = "revision 取值非法")
    )
)]
pub async fn archive(
    State(state): State<AppState>,
    auth: AdminAuth,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    ApiPath(path): ApiPath<EntryPath>,
    ApiJson(input): ApiJson<EntryLifecycleInput>,
) -> Result<impl IntoResponse, AppError> {
    let admin = require_active_admin(&state, &auth).await?;
    let key = required_idempotency_key(&headers).map_err(idempotency_key_error)?;
    require_lifecycle_v3_capabilities(&state, &[path.id]).await?;
    let mut response = service(&state)
        .with_form_contents_support(crate::lexicon::shared_forms::supported(&headers))
        .with_multiple_spellings_support(
            headers
                .get("x-tsz-multiple-spellings")
                .is_some_and(|value| value == "v1"),
        )
        .archive(
            admin.id,
            request_id.as_uuid(),
            path.id,
            key,
            input,
            lifecycle_v3_capabilities_enabled(&state),
            admin.is_super_admin(),
        )
        .await
        .map_err(map_error)?;
    project_spelling_markup(&headers, &mut response.word.forms);
    spelling_markup_response(&headers, StatusCode::OK, response)
}

#[utoipa::path(
    post,
    path = "/api/v1/admin/lexicon/entries/{id}/restore",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(EntryPath, ("Idempotency-Key" = Uuid, Header, description = "恢复命令幂等键（UUID）"), ("X-TSZ-Spelling-Markup" = Option<String>, Header, description = "v1 返回拼写标注；缺省或未知值返回旧客户端兼容视图，不改变存储与幂等命令。", example = "v1"), ("X-TSZ-Spelling-Speech" = Option<String>, Header, description = "v1 返回独立拼写试听配置；缺省或未知值省略该字段，不改变存储。", example = "v1"), ("X-TSZ-Spelling-Accent-Content" = Option<String>, Header, description = "v1 返回 spelling_speech.content_by_accent；缺省时返回旧客户端兼容视图。", example = "v1"), ("X-TSZ-Phoneme-Speech" = Option<String>, Header, description = "v1 返回各口音 IPA/UPS 独立停顿与音色配置；缺省或未知值省略配置，不改变存储。", example = "v1"), ("X-TSZ-Reading-Spelling-Speech" = Option<String>, Header, description = "v1 返回逐读法和口音的拼写配音及对应能力；省略时兼容旧客户端。", example = "v1"), ("X-TSZ-Voice-Models" = Option<String>, Header, description = "v1 支持已验证模型；旧读取隐藏模型配置并保护旧写"), ("X-TSZ-Voice-Versions" = Option<String>, Header, description = "v1 返回命名版本；v2 另返回正式音频引用。与 X-TSZ-Voice-Locales:v1 组合支持原生英语地区及补充音频；旧客户端读取兼容视图并拒绝有损保存。 v5 为旧整份多选推荐模型；v6 使用逐侧继承/独立、推荐来源数组、发音来源及归属；旧客户端读取兼容视图并保护旧写。", example = "v1"), ("X-TSZ-Sentence-Formatting" = Option<String>, Header, description = "v1 返回完整句子格式；缺省或未知值隐藏新增格式，并拒绝可能覆盖已有格式的旧保存。", example = "v1"), ("X-TSZ-Form-Contents" = Option<String>, Header, description = "v1 使用 shared_v1 共享内容及绑定协议；无法无损展开时旧客户端收到 409 form_contents_client_upgrade_required。", example = "v1"), ("X-TSZ-Form-Content-Reassignment" = Option<String>, Header, description = "v1 且共享内容已启用时返回 form_content_reassignment 能力；缺省或未知值省略该字段，兼容旧页面。", example = "v1"), ("X-TSZ-Multiple-Spellings" = Option<String>, Header, description = "v1 支持英美独立有序拼写列表并返回 multiple_form_spellings 能力；含多条格式的读取及写入要求此请求头。", example = "v1")),
    request_body = EntryRestoreInput,
    responses(
        (status = 200, description = "词条已恢复为草稿，不自动公开，publication 历史保持不变", body = AdminWordV3Envelope),
        (status = 400, description = "路径、header 或 JSON 非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用、必须先改密，或非超管操作他人的未发布草稿"),
        (status = 404, description = "词条不存在"),
        (status = 409, description = "revision、surface、policy、visibility 或幂等键冲突"),
        (status = 410, description = "surface 确认 snapshot 已过期"),
        (status = 422, description = "revision 取值非法"),
        (status = 503, description = "surface 确认服务不可用")
    )
)]
pub async fn restore(
    State(state): State<AppState>,
    auth: AdminAuth,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    ApiPath(path): ApiPath<EntryPath>,
    ApiJson(input): ApiJson<EntryRestoreInput>,
) -> Result<impl IntoResponse, AppError> {
    let admin = require_active_admin(&state, &auth).await?;
    let key = required_idempotency_key(&headers).map_err(idempotency_key_error)?;
    require_lifecycle_v3_capabilities(&state, &[path.id]).await?;
    let mut response = service(&state)
        .with_form_contents_support(crate::lexicon::shared_forms::supported(&headers))
        .with_multiple_spellings_support(
            headers
                .get("x-tsz-multiple-spellings")
                .is_some_and(|value| value == "v1"),
        )
        .restore(
            admin.id,
            request_id.as_uuid(),
            path.id,
            key,
            input.into(),
            lifecycle_v3_capabilities_enabled(&state),
            admin.is_super_admin(),
        )
        .await
        .map_err(map_error)?;
    project_spelling_markup(&headers, &mut response.word.forms);
    spelling_markup_response(&headers, StatusCode::OK, response)
}

#[utoipa::path(
    post,
    path = "/api/v1/admin/lexicon/entries/delete-batch",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(("Idempotency-Key" = Uuid, Header, description = "批量永久删除命令幂等键（UUID）")),
    request_body = EntryDeleteBatchInput,
    responses(
        (status = 200, description = "原子批量永久删除结果", body = EntryDeleteBatchResponse),
        (status = 400, description = "header 或 JSON 非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用或必须先改密；或普通管理员删除他人创建的词条"),
        (status = 404, description = "任一词条不存在"),
        (status = 409, description = "任一 revision 冲突、幂等键冲突，或任一词条已有发布历史/被其他草稿引用"),
        (status = 422, description = "批量为空、重复、超限或 revision 非法")
    )
)]
pub async fn delete_batch(
    State(state): State<AppState>,
    auth: AdminAuth,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    ApiJson(input): ApiJson<EntryDeleteBatchInput>,
) -> Result<impl IntoResponse, AppError> {
    let admin = require_active_admin(&state, &auth).await?;
    let key = required_idempotency_key(&headers).map_err(idempotency_key_error)?;
    let entry_ids = input
        .entries
        .iter()
        .map(|entry| entry.id)
        .collect::<Vec<_>>();
    require_lifecycle_v3_capabilities(&state, &entry_ids).await?;
    let is_super_admin = admin.is_super_admin();
    let response = service(&state)
        .delete_draft_batch(
            admin.id,
            request_id.as_uuid(),
            key,
            input.entries,
            lifecycle_v3_capabilities_enabled(&state),
            is_super_admin,
        )
        .await
        .map_err(map_error)?;
    Ok((StatusCode::OK, Json(response)))
}

#[utoipa::path(
    post,
    path = "/api/v1/admin/lexicon/entries/archive-batch",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(("Idempotency-Key" = Uuid, Header, description = "批量归档命令幂等键（UUID）"), ("X-TSZ-Spelling-Markup" = Option<String>, Header, description = "v1 返回拼写标注；缺省或未知值返回旧客户端兼容视图，不改变存储与幂等命令。", example = "v1"), ("X-TSZ-Spelling-Speech" = Option<String>, Header, description = "v1 返回独立拼写试听配置；缺省或未知值省略该字段，不改变存储。", example = "v1"), ("X-TSZ-Spelling-Accent-Content" = Option<String>, Header, description = "v1 返回 spelling_speech.content_by_accent；缺省时返回旧客户端兼容视图。", example = "v1"), ("X-TSZ-Phoneme-Speech" = Option<String>, Header, description = "v1 返回各口音 IPA/UPS 独立停顿与音色配置；缺省或未知值省略配置，不改变存储。", example = "v1"), ("X-TSZ-Reading-Spelling-Speech" = Option<String>, Header, description = "v1 返回逐读法和口音的拼写配音及对应能力；省略时兼容旧客户端。", example = "v1"), ("X-TSZ-Voice-Models" = Option<String>, Header, description = "v1 支持已验证模型；旧读取隐藏模型配置并保护旧写"), ("X-TSZ-Voice-Versions" = Option<String>, Header, description = "v1 返回命名版本；v2 另返回正式音频引用。与 X-TSZ-Voice-Locales:v1 组合支持原生英语地区及补充音频；旧客户端读取兼容视图并拒绝有损保存。 v5 为旧整份多选推荐模型；v6 使用逐侧继承/独立、推荐来源数组、发音来源及归属；旧客户端读取兼容视图并保护旧写。", example = "v1"), ("X-TSZ-Sentence-Formatting" = Option<String>, Header, description = "v1 返回完整句子格式；缺省或未知值隐藏新增格式，并拒绝可能覆盖已有格式的旧保存。", example = "v1"), ("X-TSZ-Form-Contents" = Option<String>, Header, description = "v1 使用 shared_v1 共享内容及绑定协议；无法无损展开时旧客户端收到 409 form_contents_client_upgrade_required。", example = "v1"), ("X-TSZ-Form-Content-Reassignment" = Option<String>, Header, description = "v1 且共享内容已启用时返回 form_content_reassignment 能力；缺省或未知值省略该字段，兼容旧页面。", example = "v1"), ("X-TSZ-Multiple-Spellings" = Option<String>, Header, description = "v1 支持英美独立有序拼写列表并返回 multiple_form_spellings 能力；含多条格式的读取及写入要求此请求头。", example = "v1")),
    request_body = EntryLifecycleBatchInput,
    responses(
        (status = 200, description = "原子批量归档结果", body = EntryLifecycleBatchResponse),
        (status = 400, description = "header 或 JSON 非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用、必须先改密，或非超管操作他人的未发布草稿"),
        (status = 404, description = "任一词条不存在"),
        (status = 409, description = "任一 revision、幂等键或当前入站引用冲突"),
        (status = 422, description = "批量为空、重复、超限或 revision 非法")
    )
)]
pub async fn archive_batch(
    State(state): State<AppState>,
    auth: AdminAuth,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    ApiJson(input): ApiJson<EntryLifecycleBatchInput>,
) -> Result<impl IntoResponse, AppError> {
    let admin = require_active_admin(&state, &auth).await?;
    let key = required_idempotency_key(&headers).map_err(idempotency_key_error)?;
    let entry_ids = input
        .entries
        .iter()
        .map(|entry| entry.id)
        .collect::<Vec<_>>();
    require_lifecycle_v3_capabilities(&state, &entry_ids).await?;
    let mut response = service(&state)
        .with_form_contents_support(crate::lexicon::shared_forms::supported(&headers))
        .with_multiple_spellings_support(
            headers
                .get("x-tsz-multiple-spellings")
                .is_some_and(|value| value == "v1"),
        )
        .archive_batch(
            admin.id,
            request_id.as_uuid(),
            key,
            input,
            lifecycle_v3_capabilities_enabled(&state),
            admin.is_super_admin(),
        )
        .await
        .map_err(map_error)?;
    for word in &mut response.words {
        project_spelling_markup(&headers, &mut word.forms);
    }
    spelling_markup_response(&headers, StatusCode::OK, response)
}

#[utoipa::path(
    post,
    path = "/api/v1/admin/lexicon/entries/restore-batch",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(("Idempotency-Key" = Uuid, Header, description = "批量恢复命令幂等键（UUID）"), ("X-TSZ-Spelling-Markup" = Option<String>, Header, description = "v1 返回拼写标注；缺省或未知值返回旧客户端兼容视图，不改变存储与幂等命令。", example = "v1"), ("X-TSZ-Spelling-Speech" = Option<String>, Header, description = "v1 返回独立拼写试听配置；缺省或未知值省略该字段，不改变存储。", example = "v1"), ("X-TSZ-Spelling-Accent-Content" = Option<String>, Header, description = "v1 返回 spelling_speech.content_by_accent；缺省时返回旧客户端兼容视图。", example = "v1"), ("X-TSZ-Phoneme-Speech" = Option<String>, Header, description = "v1 返回各口音 IPA/UPS 独立停顿与音色配置；缺省或未知值省略配置，不改变存储。", example = "v1"), ("X-TSZ-Reading-Spelling-Speech" = Option<String>, Header, description = "v1 返回逐读法和口音的拼写配音及对应能力；省略时兼容旧客户端。", example = "v1"), ("X-TSZ-Voice-Models" = Option<String>, Header, description = "v1 支持已验证模型；旧读取隐藏模型配置并保护旧写"), ("X-TSZ-Voice-Versions" = Option<String>, Header, description = "v1 返回命名版本；v2 另返回正式音频引用。与 X-TSZ-Voice-Locales:v1 组合支持原生英语地区及补充音频；旧客户端读取兼容视图并拒绝有损保存。 v5 为旧整份多选推荐模型；v6 使用逐侧继承/独立、推荐来源数组、发音来源及归属；旧客户端读取兼容视图并保护旧写。", example = "v1"), ("X-TSZ-Sentence-Formatting" = Option<String>, Header, description = "v1 返回完整句子格式；缺省或未知值隐藏新增格式，并拒绝可能覆盖已有格式的旧保存。", example = "v1"), ("X-TSZ-Form-Contents" = Option<String>, Header, description = "v1 使用 shared_v1 共享内容及绑定协议；无法无损展开时旧客户端收到 409 form_contents_client_upgrade_required。", example = "v1"), ("X-TSZ-Form-Content-Reassignment" = Option<String>, Header, description = "v1 且共享内容已启用时返回 form_content_reassignment 能力；缺省或未知值省略该字段，兼容旧页面。", example = "v1"), ("X-TSZ-Multiple-Spellings" = Option<String>, Header, description = "v1 支持英美独立有序拼写列表并返回 multiple_form_spellings 能力；含多条格式的读取及写入要求此请求头。", example = "v1")),
    request_body = EntryRestoreBatchInput,
    responses(
        (status = 200, description = "原子批量恢复结果", body = EntryLifecycleBatchResponse),
        (status = 400, description = "header 或 JSON 非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用、必须先改密，或非超管操作他人的未发布草稿"),
        (status = 404, description = "任一词条不存在"),
        (status = 409, description = "任一 revision、surface、policy、visibility 或幂等键冲突"),
        (status = 410, description = "surface 确认 snapshot 已过期"),
        (status = 422, description = "批量为空、重复、超限或 revision 非法"),
        (status = 503, description = "surface 确认服务不可用")
    )
)]
pub async fn restore_batch(
    State(state): State<AppState>,
    auth: AdminAuth,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    ApiJson(input): ApiJson<EntryRestoreBatchInput>,
) -> Result<impl IntoResponse, AppError> {
    let admin = require_active_admin(&state, &auth).await?;
    let key = required_idempotency_key(&headers).map_err(idempotency_key_error)?;
    let entry_ids = input
        .entries
        .iter()
        .map(|entry| entry.id)
        .collect::<Vec<_>>();
    require_lifecycle_v3_capabilities(&state, &entry_ids).await?;
    let mut response = service(&state)
        .with_form_contents_support(crate::lexicon::shared_forms::supported(&headers))
        .with_multiple_spellings_support(
            headers
                .get("x-tsz-multiple-spellings")
                .is_some_and(|value| value == "v1"),
        )
        .restore_batch(
            admin.id,
            request_id.as_uuid(),
            key,
            input.into(),
            lifecycle_v3_capabilities_enabled(&state),
            admin.is_super_admin(),
        )
        .await
        .map_err(map_error)?;
    for word in &mut response.words {
        project_spelling_markup(&headers, &mut word.forms);
    }
    spelling_markup_response(&headers, StatusCode::OK, response)
}
