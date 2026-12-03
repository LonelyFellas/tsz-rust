use super::*;

// --- entry query ---

#[utoipa::path(
    post,
    path = "/api/v1/admin/lexicon/entries/component-targets/search",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    request_body = SearchComponentTargetsV3Input,
    responses(
        (status = 200, description = "按关键字检索可作短语成分目标的已发布词条", body = SearchComponentTargetsV3Response),
        (status = 400, description = "JSON 非法或 page_size 越界"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用或必须先改密"),
        (status = 422, description = "q 为空、两端带空白或超过 100 码点"),
        (status = 503, description = "V3 发现能力未开启")
    )
)]
pub async fn search_component_targets(
    State(state): State<AppState>,
    auth: AdminAuth,
    ApiJson(input): ApiJson<SearchComponentTargetsV3Input>,
) -> Result<(StatusCode, Json<SearchComponentTargetsV3Response>), AppError> {
    require_active_admin(&state, &auth).await?;
    let response = service(&state)
        .search_component_targets_v3(
            input,
            component_target_search_enabled(state.smart_lexicon_v3_flags),
        )
        .await
        .map_err(map_error)?;
    Ok((StatusCode::OK, Json(response)))
}

#[utoipa::path(
    get,
    path = "/api/v1/admin/lexicon/entries/{id}",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(EntryPath, ("X-TSZ-Spelling-Markup" = Option<String>, Header, description = "v1 返回拼写标注；缺省或未知值返回旧客户端兼容视图，不改变存储与幂等命令。", example = "v1"), ("X-TSZ-Spelling-Speech" = Option<String>, Header, description = "v1 返回独立拼写试听配置；缺省或未知值省略该字段，不改变存储。", example = "v1"), ("X-TSZ-Spelling-Accent-Content" = Option<String>, Header, description = "v1 返回 spelling_speech.content_by_accent；缺省时返回旧客户端兼容视图。", example = "v1"), ("X-TSZ-Phoneme-Speech" = Option<String>, Header, description = "v1 返回各口音 IPA/UPS 独立停顿与音色配置；缺省或未知值省略配置，不改变存储。", example = "v1"), ("X-TSZ-Reading-Spelling-Speech" = Option<String>, Header, description = "v1 返回逐读法和口音的拼写配音及对应能力；省略时兼容旧客户端。", example = "v1"), ("X-TSZ-Voice-Models" = Option<String>, Header, description = "v1 支持已验证模型；旧读取隐藏模型配置并保护旧写"), ("X-TSZ-Voice-Versions" = Option<String>, Header, description = "v1 返回命名版本；v2 另返回正式音频引用。与 X-TSZ-Voice-Locales:v1 组合支持原生英语地区及补充音频；旧客户端读取兼容视图并拒绝有损保存。 v5 为旧整份多选推荐模型；v6 使用逐侧继承/独立、推荐来源数组、发音来源及归属；旧客户端读取兼容视图并保护旧写。", example = "v1"), ("X-TSZ-Sentence-Formatting" = Option<String>, Header, description = "v1 返回完整句子格式；缺省或未知值隐藏新增格式，并拒绝可能覆盖已有格式的旧保存。", example = "v1"), ("X-TSZ-Form-Contents" = Option<String>, Header, description = "v1 使用 shared_v1 共享内容及绑定协议；无法无损展开时旧客户端收到 409 form_contents_client_upgrade_required。", example = "v1"), ("X-TSZ-Form-Content-Reassignment" = Option<String>, Header, description = "v1 且共享内容已启用时返回 form_content_reassignment 能力；缺省或未知值省略该字段，兼容旧页面。", example = "v1"), ("X-TSZ-Multiple-Spellings" = Option<String>, Header, description = "v1 支持英美独立有序拼写列表并返回 multiple_form_spellings 能力；含多条格式的读取及写入要求此请求头。", example = "v1")),
    responses(
        (status = 200, description = "版本化 canonical 词条草稿", body = AdminWordDraftV3Envelope),
        (status = 400, description = "词条 ID 非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用或必须先改密"),
        (status = 404, description = "词条不存在"),
        (status = 422, description = "词条 schema_version 不受当前 reader 支持"),
        (status = 500, description = "数据库查询失败")
    )
)]
pub async fn get(
    State(state): State<AppState>,
    auth: AdminAuth,
    headers: HeaderMap,
    ApiPath(path): ApiPath<EntryPath>,
) -> Result<impl IntoResponse, AppError> {
    require_active_admin(&state, &auth).await?;
    let mut response = service(&state)
        .get_draft_any(path.id)
        .await
        .map_err(map_error)?;
    if !state.smart_lexicon_v3_flags.read {
        return Err(v3_storage_unavailable());
    }
    apply_capability_flags(
        &mut response.word.capabilities,
        state.smart_lexicon_v3_flags,
    );
    project_spelling_markup(&headers, &mut response.word.forms);
    spelling_markup_response(&headers, StatusCode::OK, response)
}

#[utoipa::path(
    get,
    path = "/api/v1/admin/lexicon/entries/{id}/inbound-references",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(EntryPath),
    responses(
        (status = 200, description = "指向本词条当前草稿节点的入站引用（多维例句标注、已发布内容词义引用、草稿关联词、短语成分用词），并标出已失效的；nodes 为完整计数，items 最多 500 条", body = InboundReferencesV3),
        (status = 400, description = "词条 ID 非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用或必须先改密"),
        (status = 404, description = "词条不存在"),
        (status = 422, description = "词条 schema_version 不受当前 reader 支持"),
        (status = 500, description = "数据库查询失败"),
        (status = 503, description = "V3 读取能力未开启")
    )
)]
pub async fn inbound_references(
    State(state): State<AppState>,
    auth: AdminAuth,
    ApiPath(path): ApiPath<EntryPath>,
) -> Result<(StatusCode, Json<InboundReferencesV3>), AppError> {
    require_active_admin(&state, &auth).await?;
    if !state.smart_lexicon_v3_flags.read {
        return Err(v3_storage_unavailable());
    }
    let response = service(&state)
        .inbound_references_v3(path.id)
        .await
        .map_err(map_error)?;
    Ok((StatusCode::OK, Json(response)))
}

#[utoipa::path(
    get,
    path = "/api/v1/admin/lexicon/entries/{id}/publications",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(EntryPath, ("X-TSZ-Spelling-Markup" = Option<String>, Header, description = "v1 返回拼写标注；缺省或未知值返回旧客户端兼容视图，不改变存储与幂等命令。", example = "v1"), ("X-TSZ-Spelling-Speech" = Option<String>, Header, description = "v1 返回独立拼写试听配置；缺省或未知值省略该字段，不改变存储。", example = "v1"), ("X-TSZ-Spelling-Accent-Content" = Option<String>, Header, description = "v1 返回 spelling_speech.content_by_accent；缺省时返回旧客户端兼容视图。", example = "v1"), ("X-TSZ-Phoneme-Speech" = Option<String>, Header, description = "v1 返回各口音 IPA/UPS 独立停顿与音色配置；缺省或未知值省略配置，不改变存储。", example = "v1"), ("X-TSZ-Reading-Spelling-Speech" = Option<String>, Header, description = "v1 返回逐读法和口音的拼写配音及对应能力；省略时兼容旧客户端。", example = "v1"), ("X-TSZ-Voice-Models" = Option<String>, Header, description = "v1 支持已验证模型；旧读取隐藏模型配置并保护旧写"), ("X-TSZ-Voice-Versions" = Option<String>, Header, description = "v1 返回命名版本；v2 另返回正式音频引用。与 X-TSZ-Voice-Locales:v1 组合支持原生英语地区及补充音频；旧客户端读取兼容视图并拒绝有损保存。 v5 为旧整份多选推荐模型；v6 使用逐侧继承/独立、推荐来源数组、发音来源及归属；旧客户端读取兼容视图并保护旧写。", example = "v1"), ("X-TSZ-Sentence-Formatting" = Option<String>, Header, description = "v1 返回完整句子格式；缺省或未知值隐藏新增格式，并拒绝可能覆盖已有格式的旧保存。", example = "v1"), ("X-TSZ-Form-Contents" = Option<String>, Header, description = "v1 使用 shared_v1 共享内容及绑定协议；无法无损展开时旧客户端收到 409 form_contents_client_upgrade_required。", example = "v1"), ("X-TSZ-Form-Content-Reassignment" = Option<String>, Header, description = "v1 且共享内容已启用时返回 form_content_reassignment 能力；缺省或未知值省略该字段，兼容旧页面。", example = "v1"), ("X-TSZ-Multiple-Spellings" = Option<String>, Header, description = "v1 支持英美独立有序拼写列表并返回 multiple_form_spellings 能力；含多条格式的读取及写入要求此请求头。", example = "v1")),
    responses(
        (status = 200, description = "不可变 publication 历史，按各 snapshot 自身 schema_version 判别", body = AdminWordPublicationListResponse),
        (status = 400, description = "词条 ID 非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用或必须先改密"),
        (status = 404, description = "词条不存在"),
        (status = 422, description = "历史 snapshot schema_version 不受当前 reader 支持"),
        (status = 500, description = "数据库查询或 snapshot 解码失败")
    )
)]
pub async fn list_publications(
    State(state): State<AppState>,
    auth: AdminAuth,
    headers: HeaderMap,
    ApiPath(path): ApiPath<EntryPath>,
) -> Result<impl IntoResponse, AppError> {
    require_active_admin(&state, &auth).await?;
    let mut response = service(&state)
        .publication_history(path.id)
        .await
        .map_err(map_error)?;
    for publication in &mut response.publications {
        apply_capability_flags(
            &mut publication.word.capabilities,
            state.smart_lexicon_v3_flags,
        );
        project_spelling_markup(&headers, &mut publication.word.forms);
    }
    spelling_markup_response(&headers, StatusCode::OK, response)
}

#[utoipa::path(
    get,
    path = "/api/v1/admin/lexicon/entries/{id}/publications/{publication_id}",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(PublicationPath, ("X-TSZ-Spelling-Markup" = Option<String>, Header, description = "v1 返回拼写标注；缺省或未知值返回旧客户端兼容视图，不改变存储与幂等命令。", example = "v1"), ("X-TSZ-Spelling-Speech" = Option<String>, Header, description = "v1 返回独立拼写试听配置；缺省或未知值省略该字段，不改变存储。", example = "v1"), ("X-TSZ-Spelling-Accent-Content" = Option<String>, Header, description = "v1 返回 spelling_speech.content_by_accent；缺省时返回旧客户端兼容视图。", example = "v1"), ("X-TSZ-Phoneme-Speech" = Option<String>, Header, description = "v1 返回各口音 IPA/UPS 独立停顿与音色配置；缺省或未知值省略配置，不改变存储。", example = "v1"), ("X-TSZ-Reading-Spelling-Speech" = Option<String>, Header, description = "v1 返回逐读法和口音的拼写配音及对应能力；省略时兼容旧客户端。", example = "v1"), ("X-TSZ-Voice-Models" = Option<String>, Header, description = "v1 支持已验证模型；旧读取隐藏模型配置并保护旧写"), ("X-TSZ-Voice-Versions" = Option<String>, Header, description = "v1 返回命名版本；v2 另返回正式音频引用。与 X-TSZ-Voice-Locales:v1 组合支持原生英语地区及补充音频；旧客户端读取兼容视图并拒绝有损保存。 v5 为旧整份多选推荐模型；v6 使用逐侧继承/独立、推荐来源数组、发音来源及归属；旧客户端读取兼容视图并保护旧写。", example = "v1"), ("X-TSZ-Sentence-Formatting" = Option<String>, Header, description = "v1 返回完整句子格式；缺省或未知值隐藏新增格式，并拒绝可能覆盖已有格式的旧保存。", example = "v1"), ("X-TSZ-Form-Contents" = Option<String>, Header, description = "v1 使用 shared_v1 共享内容及绑定协议；无法无损展开时旧客户端收到 409 form_contents_client_upgrade_required。", example = "v1"), ("X-TSZ-Form-Content-Reassignment" = Option<String>, Header, description = "v1 且共享内容已启用时返回 form_content_reassignment 能力；缺省或未知值省略该字段，兼容旧页面。", example = "v1"), ("X-TSZ-Multiple-Spellings" = Option<String>, Header, description = "v1 支持英美独立有序拼写列表并返回 multiple_form_spellings 能力；含多条格式的读取及写入要求此请求头。", example = "v1")),
    responses(
        (status = 200, description = "按 snapshot 自身 schema_version 判别的不可变 publication", body = AdminWordPublicationEnvelope),
        (status = 400, description = "词条或 publication ID 非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用或必须先改密"),
        (status = 404, description = "publication 不存在"),
        (status = 422, description = "历史 snapshot schema_version 不受当前 reader 支持"),
        (status = 503, description = "V3 reader 能力未启用"),
        (status = 500, description = "数据库查询或 snapshot 解码失败")
    )
)]
pub async fn get_publication(
    State(state): State<AppState>,
    auth: AdminAuth,
    headers: HeaderMap,
    ApiPath(path): ApiPath<PublicationPath>,
) -> Result<impl IntoResponse, AppError> {
    require_active_admin(&state, &auth).await?;
    let mut response = service(&state)
        .publication(path.id, path.publication_id)
        .await
        .map_err(map_error)?;
    if !state.smart_lexicon_v3_flags.read {
        return Err(v3_storage_unavailable());
    }
    apply_capability_flags(
        &mut response.publication.word.capabilities,
        state.smart_lexicon_v3_flags,
    );
    project_spelling_markup(&headers, &mut response.publication.word.forms);
    spelling_markup_response(&headers, StatusCode::OK, response)
}

#[utoipa::path(
    get,
    path = "/api/v1/admin/lexicon/surface-match-snapshots/{snapshot_id}",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(SurfaceMatchSnapshotPathV2, SurfaceMatchSnapshotQueryV2),
    responses(
        (status = 200, description = "不可变且可按 schema_version 判别的 surface match snapshot 下一页", body = SurfaceMatchPageV3),
        (status = 400, description = "snapshot ID 或 cursor 非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用或必须先改密"),
        (status = 409, description = "snapshot 绑定的 surface policy 已变化"),
        (status = 410, description = "snapshot 已过期或 expand 阶段尚未建立"),
        (status = 503, description = "snapshot 存储不可用")
    )
)]
pub async fn surface_match_snapshot_page(
    State(state): State<AppState>,
    auth: AdminAuth,
    ApiPath(path): ApiPath<SurfaceMatchSnapshotPathV2>,
    ApiQuery(query): ApiQuery<SurfaceMatchSnapshotQueryV2>,
) -> Result<(StatusCode, Json<SurfaceMatchPageV3>), AppError> {
    require_active_admin(&state, &auth).await?;
    let snapshots = crate::lexicon::surface_snapshot::SurfaceSnapshotStore::with_policy_prefix(
        state.redis.clone(),
        state.surface_policy_prefix.clone(),
    );
    match snapshots
        .page(auth.subject, path.snapshot_id, &query.cursor)
        .await
    {
        Ok(page) => Ok((StatusCode::OK, Json(page))),
        Err(crate::lexicon::surface_snapshot::SurfaceSnapshotError::Expired) => {
            Err(AppError::gone(
                ErrorCode::SurfaceMatchSnapshotExpired,
                "surface match snapshot expired",
            ))
        }
        Err(crate::lexicon::surface_snapshot::SurfaceSnapshotError::InvalidCursor) => {
            Err(AppError::bad_request(
                ErrorCode::InvalidQuery,
                "snapshot cursor is invalid or reused",
            ))
        }
        Err(crate::lexicon::surface_snapshot::SurfaceSnapshotError::PolicyChanged(name)) => {
            let policy = crate::lexicon::surface_policy::SurfacePolicyStore::with_prefix(
                state.redis.clone(),
                state.surface_policy_prefix.clone(),
            )
            .policy(name)
            .await
            .map_err(surface_policy_store_unavailable)?;
            Err(AppError::conflict(
                ErrorCode::SurfacePolicyChanged,
                None,
                "surface policy changed",
            )
            .with_meta(ProblemMeta {
                current_policy_name: Some(policy.name),
                current_policy_epoch: Some(policy.epoch),
                ..ProblemMeta::default()
            }))
        }
        Err(error @ crate::lexicon::surface_snapshot::SurfaceSnapshotError::Pool(_))
        | Err(error @ crate::lexicon::surface_snapshot::SurfaceSnapshotError::Redis(_))
        | Err(error @ crate::lexicon::surface_snapshot::SurfaceSnapshotError::Json(_)) => {
            Err(AppError::unavailable_with_source(
                ErrorCode::ServiceUnavailable,
                "surface snapshot service unavailable",
                error,
            ))
        }
        Err(error) => Err(AppError::internal(error)),
    }
}

fn surface_policy_store_unavailable(
    error: crate::lexicon::surface_policy::SurfacePolicyStoreError,
) -> AppError {
    AppError::unavailable_with_source(
        ErrorCode::ServiceUnavailable,
        "surface policy service unavailable",
        error,
    )
}

// --- queries ---

#[utoipa::path(
    get,
    path = "/api/v1/admin/lexicon/entries",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(AdminWordListQuery),
    responses(
        (status = 200, description = "智能词库分页列表", body = AdminWordListResponse),
        (status = 400, description = "查询参数非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用或必须先改密"),
        (status = 422, description = "列表包含当前 reader 不支持的 schema_version"),
        (status = 500, description = "数据库查询失败")
    )
)]
pub async fn list(
    State(state): State<AppState>,
    auth: AdminAuth,
    ApiQuery(query): ApiQuery<AdminWordListQuery>,
) -> Result<impl IntoResponse, AppError> {
    require_active_admin(&state, &auth).await?;
    let response = service(&state)
        .list(auth.subject, query, state.smart_lexicon_v3_flags.read)
        .await
        .map_err(map_error)?;
    Ok((StatusCode::OK, Json(response)))
}

#[utoipa::path(
    get,
    path = "/api/v1/admin/lexicon/entries/related-search",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    params(RelatedSearchQuery),
    responses(
        (status = 200, description = "搜索当前发布版本中的关联词目标", body = RelatedSearchResponse),
        (status = 400, description = "查询参数非法"),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用或必须先改密"),
        (status = 422, description = "publication snapshot schema_version 不受当前 reader 支持"),
        (status = 500, description = "数据库查询或发布快照解析失败")
    )
)]
pub async fn related_search(
    State(state): State<AppState>,
    auth: AdminAuth,
    ApiQuery(query): ApiQuery<RelatedSearchQuery>,
) -> Result<impl IntoResponse, AppError> {
    require_active_admin(&state, &auth).await?;
    let response = service(&state)
        .related_search(auth.subject, query, state.smart_lexicon_v3_flags.read)
        .await
        .map_err(map_error)?;
    Ok((StatusCode::OK, Json(response)))
}

#[utoipa::path(
    get,
    path = "/api/v1/admin/lexicon/entries/creators",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, description = "词条创建人筛选选项（含已停用的创建人）", body = Vec<AdminWordCreator>),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "无词库访问权限"),
        (status = 500, description = "数据库查询失败")
    )
)]
pub async fn creators(
    State(state): State<AppState>,
    auth: AdminAuth,
) -> Result<impl IntoResponse, AppError> {
    require_active_admin(&state, &auth).await?;
    let response = service(&state)
        .creators(state.smart_lexicon_v3_flags.read)
        .await
        .map_err(map_error)?;
    Ok((StatusCode::OK, Json(response)))
}

#[utoipa::path(
    get,
    path = "/api/v1/admin/lexicon/entries/stats",
    tag = "admin-lexicon",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, description = "累计、今日和本月词条数", body = AdminWordStats),
        (status = 401, description = "管理员身份无效"),
        (status = 403, description = "账号已禁用或必须先改密"),
        (status = 500, description = "数据库查询失败")
    )
)]
pub async fn stats(
    State(state): State<AppState>,
    auth: AdminAuth,
) -> Result<impl IntoResponse, AppError> {
    require_active_admin(&state, &auth).await?;
    let response = service(&state)
        .stats(state.smart_lexicon_v3_flags.read)
        .await
        .map_err(map_error)?;
    Ok((StatusCode::OK, Json(response)))
}
