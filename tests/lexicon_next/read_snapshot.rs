use super::{publications::full_call, *};
use std::time::Duration;

fn assert_version(response: &Value, revision: i64, text: &str, linked: bool) {
    let content = response.get("draft").unwrap_or(response);
    let variant = &content["grammar_structures"][0]["variants"][0];
    assert_eq!(response["revision"], revision);
    assert_eq!(variant["content"]["text"], text);
    let surface = variant.pointer("/form_links/0/source_segments/0/surface");
    assert_eq!(surface.and_then(Value::as_str), linked.then_some(text));
    assert_sentence_version(
        &response["sentence_resources"][0],
        revision - 1,
        text,
        linked,
    );
    assert_eq!(response["dialect_senses"][0]["note"], text);
}

fn assert_sentence_version(sentence: &Value, revision: i64, text: &str, linked: bool) {
    assert_eq!(sentence["revision"], revision);
    assert_eq!(sentence["draft"]["variants"][0]["content"]["text"], text);
    let association =
        sentence.pointer("/draft/variants/0/associations/0/source_segments/0/surface");
    assert_eq!(association.and_then(Value::as_str), linked.then_some(text));
}

#[sqlx::test]
async fn entry_views_and_standalone_sentence_read_a_single_snapshot(pool: PgPool) {
    let actor = admin(&pool, SENTENCE_EDIT).await;
    let state = AppState::for_test(pool.clone());
    let entry = create(&state, actor).await;
    let path = format!("/entries/{}", entry["id"].as_str().unwrap());
    let view_path = format!("{path}/view?target_locale=en-GB&medium_locale=zh-Hans");
    let target = create(&state, actor).await;
    let mut target_draft = target["draft"].clone();
    target_draft["form_editor"] = form_editor();
    let target_path = format!("/entries/{}", target["id"].as_str().unwrap());
    let (status, target_saved) = full_call(
        &state,
        actor,
        "PUT",
        &target_path,
        json!({"expected_revision":1,"draft":target_draft}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{target_saved}");
    let mut old = draft();
    old["grammar_structures"] = json!([{
        "id": Uuid::now_v7(), "part_of_speech":"noun", "sub_pos":"N-COUNT",
        "variants":[{"id":Uuid::now_v7(), "locale":"en",
            "content":{"version":2, "text":"before", "annotations":[]}}]
    }]);
    let sentence = Uuid::now_v7();
    old["senses"][0]["sentence_ids"] = json!([sentence]);
    let mut change = json!({"id":sentence, "target_locale":"en-GB", "medium_locale":"zh-Hans",
        "variant":sentence_variant("en-GB","zh-Hans","before")});
    let mut dialect = json!({"sense_id":old["senses"][0]["id"],"usage":"en-GB","no_equivalent":true,"note":"before"});
    let (status, saved) = full_call(
        &state,
        actor,
        "PUT",
        &path,
        json!({"expected_revision":1,"draft":old,"dialect_changes":[dialect],"sentence_changes":[change]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let pos = &target_draft["form_editor"]["pos"][0];
    let form = &pos["forms"][0];
    let mut new = old.clone();
    let variant = &mut new["grammar_structures"][0]["variants"][0];
    variant["content"]["text"] = json!("centre");
    variant["form_links"] = json!([{
        "id":Uuid::now_v7(), "source_segments":[{"start":0,"end":6,"surface":"centre"}],
        "target_source":"lexicon_next", "target_word_id":target["id"], "target_pos_id":pos["pos_id"],
        "target_form_id":form["id"], "target_variant_id":form["regional_bindings"]["uk"]["id"],
        "target_dialect":"uk"
    }]);

    // Hold the real PUT immediately before it advances the revision. Readers can still
    // read the previous draft, then queue on the corresponding links until the writer commits.
    sqlx::raw_sql(
        "
        CREATE FUNCTION test_pause_revision() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            LOCK TABLE lexicon_next.grammar_form_links, lexicon_next.sentence_associations IN ACCESS EXCLUSIVE MODE;
            PERFORM pg_advisory_xact_lock(318371);
            RETURN NEW;
        END $$;
        CREATE TRIGGER test_pause_revision BEFORE UPDATE OF revision ON lexicon_next.entries
        FOR EACH ROW EXECUTE FUNCTION test_pause_revision()
    ",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(318371)")
        .execute(&mut *gate)
        .await
        .unwrap();
    change["expected_revision"] = json!(1);
    change["variant"]["content"]["text"] = json!("centre");
    change["variant"]["associations"] = json!([{
        "id":Uuid::now_v7(), "source_dialect":"uk",
        "source_segments":[{"start":0,"end":6,"surface":"centre"}],
        "target":{"state":"entry_only","target_source":"lexicon_next","target_entry_id":target["id"]}
    }]);
    dialect["note"] = json!("centre");
    let mut writer = tokio::spawn({
        let state = state.clone();
        let path = path.clone();
        async move {
            full_call(
                &state,
                actor,
                "PUT",
                &path,
                json!({"expected_revision":2,"draft":new,"dialect_changes":[dialect],"sentence_changes":[change]}),
            )
            .await
        }
    });
    tokio::select! {
        _ = wait_for_link_locks(&mut gate, "lexicon_next.sentence_associations", "AccessExclusiveLock", true, 1) => {}
        result = &mut writer => panic!("PUT ended before revision barrier: {result:?}"),
    }
    let read = |path: String| {
        let state = state.clone();
        tokio::spawn(async move { full_call(&state, actor, "GET", &path, Value::Null).await })
    };
    let detail = read(path.clone());
    let view = read(view_path.clone());
    let sentence_path = format!("/sentences/{sentence}");
    let standalone = read(sentence_path.clone());
    wait_for_link_locks(
        &mut gate,
        "lexicon_next.grammar_form_links",
        "AccessShareLock",
        false,
        2,
    )
    .await;
    wait_for_link_locks(
        &mut gate,
        "lexicon_next.sentence_associations",
        "AccessShareLock",
        false,
        1,
    )
    .await;
    gate.commit().await.unwrap();
    let (status, saved) = writer.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{saved}");
    for response in [detail, view] {
        let (status, body) = response.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_version(&body, 2, "before", false);
    }
    let (status, body) = standalone.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_sentence_version(&body, 1, "before", false);
    let (status, body) = full_call(&state, actor, "GET", &sentence_path, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_sentence_version(&body, 2, "centre", true);
    let words_only = admin(&pool, &["words.access"]).await;
    for endpoint in [&path, &view_path] {
        let (status, body) = full_call(&state, actor, "GET", endpoint, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_version(&body, 3, "centre", true);
        let (status, restricted) =
            full_call(&state, words_only, "GET", endpoint, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{restricted}");
        assert!(restricted.get("sentence_resources").is_none());
        let (status, legacy) = call_grammar(&state, actor, "GET", endpoint, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{legacy}");
        assert!(legacy.get("sentence_resources").is_none());
        let (status, partial) =
            unified_sentence_client(&state, actor, "GET", endpoint, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{partial}");
        let sentence = &partial["sentence_resources"][0]["draft"]["variants"][0];
        assert_eq!(sentence["content"]["text"], "centre");
        assert!(sentence.get("associations").is_none());
        let content = legacy.get("draft").unwrap_or(&legacy);
        assert!(
            content["grammar_structures"][0]["variants"][0]
                .get("form_links")
                .is_none()
        );
    }
    assert_view_negotiation(&state, &view_path, sentence, words_only, &pool).await;
    let (status, _) = full_call(
        &state,
        actor,
        "PUT",
        &path,
        json!({"expected_revision":2,"draft":old}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

// Exercise the same saved links with only the headers needed for each projection.
async fn assert_view_negotiation(
    state: &AppState,
    path: &str,
    sentence: Uuid,
    words_only: Uuid,
    pool: &PgPool,
) {
    let reader = admin(pool, &["words.access", "sentences.access"]).await;
    let view = async |actor, headers: &[(&str, &str)]| {
        let (status, body) = request(state, actor, "GET", path, &Value::Null, headers).await;
        assert_eq!(status, StatusCode::OK, "{headers:?}: {body}");
        body
    };
    let grammar = ("x-tsz-next-grammar", "v1");
    let links = ("x-tsz-next-grammar-form-links", "v1");
    let sentences = ("x-tsz-next-sentences", "v1");
    let details = ("x-tsz-next-sentence-details", "v1");
    let drafts = ("x-tsz-next-sentence-drafts", "v1");
    let associations = ("x-tsz-next-sentence-associations", "v1");
    for headers in [
        &[][..],
        &[links, associations],
        &[links, details, drafts, associations],
        &[
            (grammar.0, "v2"),
            links,
            (sentences.0, "V1"),
            details,
            drafts,
            associations,
        ],
    ] {
        let body = view(reader, headers).await;
        assert!(body.get("grammar_structures").is_none());
        assert!(body.get("grammar_issues").is_none());
        assert!(body["senses"][0].get("sentence_ids").is_none());
        assert!(body.get("sentence_resources").is_none());
    }
    for headers in [
        &[sentences][..],
        &[sentences, details, associations],
        &[sentences, drafts, associations],
    ] {
        let body = view(reader, headers).await;
        assert_eq!(body["senses"][0]["sentence_ids"], json!([sentence]));
        assert!(body.get("sentence_resources").is_none());
    }

    let headers = [grammar, links, sentences, details, drafts, associations];
    let body = view(reader, &headers).await;
    let grammar_link = "/grammar_structures/0/variants/0/form_links/0/source_segments/0/surface";
    assert_eq!(body.pointer(grammar_link), Some(&json!("centre")));
    assert_sentence_version(&body["sentence_resources"][0], 2, "centre", true);

    let restricted = view(words_only, &headers).await;
    assert_eq!(restricted.pointer(grammar_link), Some(&json!("centre")));
    assert!(restricted["senses"][0].get("sentence_ids").is_none());
    assert!(restricted.get("sentence_resources").is_none());

    let sentences_only = admin(pool, &["sentences.access"]).await;
    let (status, _) = request(state, sentences_only, "GET", path, &Value::Null, &headers).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

async fn wait_for_link_locks(
    gate: &mut sqlx::PgConnection,
    relation: &str,
    mode: &str,
    granted: bool,
    count: i64,
) {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let locks: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_locks WHERE database=(SELECT oid FROM pg_database WHERE datname=current_database()) AND relation=$3::text::regclass AND mode=$1 AND granted=$2")
                .bind(mode).bind(granted).bind(relation).fetch_one(&mut *gate).await.unwrap();
            if locks == count { break }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap_or_else(|_| panic!("timed out waiting for {count} {mode} locks on {relation}, granted={granted}"));
}
