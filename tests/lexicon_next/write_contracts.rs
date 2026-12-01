use super::*;

async fn request(
    state: &AppState,
    actor: Uuid,
    method: &str,
    path: &str,
    body: &Value,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(format!("{ROOT}{path}"))
        .header(
            "authorization",
            format!(
                "Bearer {}",
                state.admin_token_manager.generate(actor, "admin").unwrap()
            ),
        )
        .header("content-type", "application/json");
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let response = tsz_rust::router(state.clone())
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn create_input(headword: &str) -> Value {
    json!({"target_language":"en","kind":"word","headword":headword})
}

#[sqlx::test]
async fn create_replays_original_revision_and_reserves_deleted_keys(pool: PgPool) {
    let owner = admin(
        &pool,
        &[
            "words.access",
            "words.create",
            "words.edit",
            "words.archive",
        ],
    )
    .await;
    let other = admin(&pool, EDIT).await;
    let state = AppState::for_test(pool.clone());
    let key = Uuid::now_v7().to_string();
    let headers = [("Idempotency-Key", key.as_str())];
    let plain = create_input("centre");
    let mut keyed = plain.clone();
    keyed["idempotency_key"] = json!(key);

    let (old, negotiated) = tokio::join!(
        request(&state, owner, "GET", "/capabilities", &Value::Null, &[]),
        request(
            &state,
            owner,
            "GET",
            "/capabilities",
            &Value::Null,
            &[("X-TSZ-Next-Create-Idempotency", "v1")]
        ),
    );
    assert!(old.1.get("create_idempotency").is_none());
    assert_eq!(negotiated.1["create_idempotency"], true);
    let (first, duplicate) = tokio::join!(
        request(&state, owner, "POST", "/entries", &plain, &headers),
        request(&state, owner, "POST", "/entries", &keyed, &headers),
    );
    let (status, entry) = first;
    assert_eq!(status, StatusCode::CREATED, "{entry}");
    assert_eq!(duplicate, (status, entry.clone()));
    let id = entry["id"].as_str().unwrap();
    let path = format!("/entries/{id}");
    let (status, updated) = call(
        &state,
        Some(owner),
        "PUT",
        &path,
        json!({"expected_revision":1,"draft":draft()}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["revision"], 2);
    assert_eq!(
        request(&state, owner, "POST", "/entries", &keyed, &[]).await,
        (StatusCode::CREATED, entry.clone())
    );

    let (status, problem) = request(
        &state,
        owner,
        "POST",
        "/entries",
        &create_input("same key different intent"),
        &headers,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "idempotency_conflict");
    for (header, value) in [
        ("Idempotency-Key", "invalid"),
        ("Idempotency-Key", "00000000-0000-0000-0000-000000000000"),
    ] {
        assert_eq!(
            request(
                &state,
                owner,
                "POST",
                "/entries",
                &plain,
                &[(header, value)]
            )
            .await
            .0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let mismatched = Uuid::now_v7().to_string();
    assert_eq!(
        request(
            &state,
            owner,
            "POST",
            "/entries",
            &keyed,
            &[("Idempotency-Key", &mismatched)]
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let independent = request(&state, owner, "POST", "/entries", &plain, &[]).await;
    assert_eq!(independent.0, StatusCode::CREATED);
    assert_ne!(independent.1["id"], entry["id"]);
    let separate_actor = request(&state, other, "POST", "/entries", &keyed, &headers).await;
    assert_eq!(separate_actor.0, StatusCode::CREATED);
    assert_ne!(separate_actor.1["id"], entry["id"]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM lexicon_next.entries")
            .fetch_one(&pool)
            .await
            .unwrap(),
        3
    );

    sqlx::query(
        "DELETE FROM admin_permission_grants WHERE admin_id=$1 AND permission_key='words.create'",
    )
    .bind(owner)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        request(&state, owner, "POST", "/entries", &keyed, &headers)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE admins SET role='super_admin' WHERE id=$1")
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    for (action, lifecycle) in [("archive", 1), ("delete", 2)] {
        let response = call(
            &state,
            Some(owner),
            "POST",
            "/workspace/commands",
            list_command(action, &[(&updated, lifecycle)]),
        )
        .await;
        assert_eq!(response.0, StatusCode::OK, "{}", response.1);
    }
    let (status, problem) = request(&state, owner, "POST", "/entries", &keyed, &headers).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "idempotency_conflict");
    assert_eq!(
        call(&state, Some(owner), "GET", &path, Value::Null).await.0,
        StatusCode::NOT_FOUND
    );
    let error = sqlx::raw_sql(CONTRACTS_DOWN)
        .execute(&pool)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("creation receipts exist"),
        "{error}"
    );
}

#[sqlx::test]
async fn normalized_annotations_reject_rename_and_atomic_restore(pool: PgPool) {
    let owner = admin(
        &pool,
        &[
            "words.access",
            "words.create",
            "words.edit",
            "words.archive",
            "words.restore",
        ],
    )
    .await;
    let state = AppState::for_test(pool.clone());
    let mut entries = Vec::new();
    // Lifecycle commands sort IDs. The first, conflict-free item must roll back if the later restore conflicts.
    for word in ["batch", "it’s  fine", "separate", "ＩTʼs　fine"] {
        let (status, entry) =
            call(&state, Some(owner), "POST", "/entries", create_input(word)).await;
        assert_eq!(status, StatusCode::CREATED, "{entry}");
        entries.push(entry);
    }
    let [batch, first, rename, duplicate] = entries.as_slice() else {
        unreachable!()
    };
    let annotate = |entry: &Value| {
        format!(
            "/workspace/entries/{}/annotation",
            entry["id"].as_str().unwrap()
        )
    };
    let patch = json!({"annotation":"1","base_annotation_revision":1});
    let first_path = annotate(first);
    let duplicate_path = annotate(duplicate);
    let (a, b) = tokio::join!(
        call(&state, Some(owner), "PATCH", &first_path, patch.clone()),
        call(&state, Some(owner), "PATCH", &duplicate_path, patch.clone()),
    );
    let (active, available) = if a.0 == StatusCode::OK {
        assert_eq!(b.1["code"], "annotation_conflict", "{b:?}");
        (first, duplicate)
    } else {
        assert_eq!(b.0, StatusCode::OK, "{b:?}");
        assert_eq!(a.1["code"], "annotation_conflict", "{a:?}");
        (duplicate, first)
    };
    let first_id = active["id"].as_str().unwrap();
    let rename_path = format!("/entries/{}", rename["id"].as_str().unwrap());
    assert_eq!(
        call(
            &state,
            Some(owner),
            "PATCH",
            &annotate(rename),
            patch.clone()
        )
        .await
        .0,
        StatusCode::OK
    );
    let mut changed = rename["draft"].clone();
    changed["headword"] = json!("it'S fine");
    let (status, problem) = call(
        &state,
        Some(owner),
        "PUT",
        &rename_path,
        json!({"expected_revision":1,"draft":changed}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["code"], "annotation_conflict");
    assert_eq!(
        call(&state, Some(owner), "GET", &rename_path, Value::Null)
            .await
            .1,
        *rename
    );

    let targets = [(active, 1), (batch, 1)];
    assert_eq!(
        call(
            &state,
            Some(owner),
            "POST",
            "/workspace/commands",
            list_command("archive", &targets)
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(&state, Some(owner), "PATCH", &annotate(available), patch)
            .await
            .0,
        StatusCode::OK
    );
    let restore = list_command("restore", &[(active, 2), (batch, 2)]);
    let (status, problem) = call(
        &state,
        Some(owner),
        "POST",
        "/workspace/commands",
        restore.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["code"], "annotation_conflict");
    let (_, trash) = call(
        &state,
        Some(owner),
        "GET",
        "/workspace/entries?status=archived",
        Value::Null,
    )
    .await;
    assert_eq!(trash["pagination"]["total"], 2);
    let other = annotate(available);
    assert_eq!(
        call(
            &state,
            Some(owner),
            "PATCH",
            &other,
            json!({"annotation":"2","base_annotation_revision":2})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(&state, Some(owner), "POST", "/workspace/commands", restore)
            .await
            .0,
        StatusCode::OK
    );
    let (_, read) = call(
        &state,
        Some(owner),
        "GET",
        &format!("/workspace/entries/{first_id}"),
        Value::Null,
    )
    .await;
    assert_eq!(read["annotation"], "1");
}

const CONTRACTS_UP: &str =
    include_str!("../../migrations/20261201090000_lexicon_next_write_contracts.up.sql");
const CONTRACTS_DOWN: &str =
    include_str!("../../migrations/20261201090000_lexicon_next_write_contracts.down.sql");
const VALIDATE_UP: &str =
    include_str!("../../migrations/20261201090100_validate_lexicon_next_documents.up.sql");
const VALIDATE_DOWN: &str =
    include_str!("../../migrations/20261201090100_validate_lexicon_next_documents.down.sql");

#[sqlx::test]
async fn migration_preserves_historical_conflicts_and_validates_document_types(pool: PgPool) {
    let actor = admin(&pool, EDIT).await;
    let state = AppState::for_test(pool.clone());
    let first = create(&state, actor).await;
    let second = create(&state, actor).await;
    let id: Uuid = serde_json::from_value(first["id"].clone()).unwrap();
    let second_id: Uuid = serde_json::from_value(second["id"].clone()).unwrap();
    for sql in [
        include_str!("../../migrations/20261202090100_lexicon_next_form_match_key.down.sql"),
        include_str!("../../migrations/20261202090000_lexicon_next_workspace_lookup.down.sql"),
        VALIDATE_DOWN,
        CONTRACTS_DOWN,
    ] {
        sqlx::raw_sql(sql).execute(&pool).await.unwrap();
    }
    // The old schema accepted both a duplicate active annotation and malformed version values.
    sqlx::query("UPDATE lexicon_next.entries SET annotation='1'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE lexicon_next.draft_revisions SET document='{}' WHERE entry_id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let sentence = Uuid::now_v7();
    sqlx::query("INSERT INTO lexicon_next.sentences(id,owner_id,target_language,revision,document,create_digest) VALUES($1,$2,'en',1,'{\"schema_version\":\"1\"}','x')")
        .bind(sentence).bind(actor).execute(&pool).await.unwrap();
    let error = sqlx::raw_sql(CONTRACTS_UP)
        .execute(&pool)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("active_entry_annotation_unique"),
        "{error}"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM lexicon_next.entries WHERE annotation='1'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        2
    );
    sqlx::query("UPDATE lexicon_next.entries SET annotation='2' WHERE id=$1")
        .bind(second_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql(CONTRACTS_UP).execute(&pool).await.unwrap();
    let history = sqlx::query_scalar::<_, Value>(
        "SELECT document FROM lexicon_next.draft_revisions WHERE entry_id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(history, json!({}));
    assert!(
        sqlx::raw_sql(VALIDATE_UP)
            .execute(&pool)
            .await
            .unwrap_err()
            .to_string()
            .contains("draft_document_v1")
    );
    for bad in [
        json!({}),
        json!(null),
        json!({"schema_version":"1"}),
        json!({"schema_version":1.0}),
        json!({"schema_version":null}),
    ] {
        for (sql, key) in [
            (
                "UPDATE lexicon_next.draft_revisions SET document=$1 WHERE entry_id=$2",
                id,
            ),
            (
                "UPDATE lexicon_next.sentences SET document=$1 WHERE id=$2",
                sentence,
            ),
        ] {
            let error = sqlx::query(sql)
                .bind(&bad)
                .bind(key)
                .execute(&pool)
                .await
                .unwrap_err();
            assert!(
                error
                    .as_database_error()
                    .is_some_and(|e| e.is_check_violation()),
                "{error}"
            );
        }
    }
    sqlx::query("UPDATE lexicon_next.draft_revisions SET document=$1 WHERE entry_id=$2")
        .bind(&first["draft"])
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        sqlx::raw_sql(VALIDATE_UP)
            .execute(&pool)
            .await
            .unwrap_err()
            .to_string()
            .contains("sentence_document_v1")
    );
    sqlx::query("UPDATE lexicon_next.sentences SET document='{\"schema_version\":1,\"variants\":[]}' WHERE id=$1").bind(sentence).execute(&pool).await.unwrap();
    sqlx::raw_sql(VALIDATE_UP).execute(&pool).await.unwrap();
}
