use super::generated_source::{GeneratedSpeechSource, references, source_at};
use serde_json::json;
use uuid::Uuid;

#[test]
fn liaison_adjustments_preserve_legacy_generated_audio_sources() {
    let content =
        json!({"version":2,"text":"pick it","annotations":[{"type":"liaison","start":3,"end":6}]});
    let source = |content| -> GeneratedSpeechSource {
        serde_json::from_value(json!({"kind":"text","content":content,"grammar":true})).unwrap()
    };
    let mut adjusted = content.clone();
    adjusted["annotations"][0]["right_offset_pct"] = json!(20);
    assert_eq!(
        source(content).canonical().unwrap(),
        source(adjusted).canonical().unwrap()
    );
}

#[test]
fn spelling_references_use_the_voice_accent_and_respect_explicit_empty_pauses() {
    let rich = |duration_ms| {
        json!({
            "version": 2, "text": "give up", "annotations": [
                {"type": "pause", "at": 4, "duration_ms": duration_ms}
            ]
        })
    };
    let voice = |locale| {
        json!({
            "voice_id": "voice", "locale": locale, "enabled": true,
            "rate_percent": 0, "audio_asset_id": Uuid::now_v7()
        })
    };
    let owner = json!({
        "content": rich(250),
        "content_by_accent": {"uk": {"version": 2, "text": "give up", "annotations": []}},
        "voice_profile": {"voices": [voice("en-AU"), voice("en-US")]}
    });
    let refs = references(&owner).unwrap();
    assert_eq!(
        serde_json::to_value(&refs[0].source).unwrap()["content"]["annotations"],
        json!([])
    );
    assert_eq!(
        serde_json::to_value(&refs[1].source).unwrap()["content"],
        rich(250)
    );
}

#[sqlx::test]
async fn shared_spelling_validates_each_accent_with_its_own_content(pool: sqlx::PgPool) {
    super::preview::PreviewRepository::new(pool.clone())
        .ensure_catalog_voices()
        .await
        .unwrap();
    let flash_alias: String = sqlx::query_scalar(
        "SELECT alias FROM speech.voices WHERE provider_voice_id='en-US-Tiana:DragonHDFlashLatestNeural'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let voice = |alias: &str, locale| json!({"voice_id":alias,"version_id":Uuid::now_v7(),"locale":locale,"enabled":true,"rate_percent":0});
    let content = json!({
        "version":2,"text":"give up","annotations":[{"type":"pause","at":4,"duration_ms":500}]
    });
    let plain = json!({"version":2,"text":"give up","annotations":[]});
    let mut value = json!({"forms":{"contents":[{
        "id":Uuid::now_v7(),
        "regional_variants":{"common":{
            "id":Uuid::now_v7(),"dialect":"common","spelling":"give up",
            "pronunciations":[{"id":Uuid::now_v7(),"synthesis":{"use_spelling":true}}],
            "spelling_speech":{
                "content":content,
                "content_by_accent":{"us":plain},
                "voice_profile":{
                    "dubbing":{"area":"word","uk":{"mode":"local"},"us":{"mode":"local"}},
                    "voices":[voice("en-gb-sonianeural","en-GB"),voice(&flash_alias,"en-US")]
                }
            }
        }}
    }]}});
    let mut conn = pool.acquire().await.unwrap();
    super::generated::validate_bindings(&mut conn, &value)
        .await
        .expect("Flash should see the explicitly empty US content");
    value["forms"]["contents"][0]["regional_variants"]["common"]["spelling_speech"]["content_by_accent"] =
        json!({"uk":plain,"us":content});
    assert!(
        super::generated::validate_bindings(&mut conn, &value)
            .await
            .is_err(),
        "Flash must reject a pause on its own side"
    );
}

#[test]
fn text_source_paths_preserve_field_priority_and_null_validation() {
    let rich = |text| json!({"version":2,"text":text,"annotations":[]});
    let fields = ["content", "value", "name_en_rich", "dict_phonetic_rich"];
    let version = json!({"voice_id":"sonia","enabled":true,"rate_percent":0,"version_id":Uuid::now_v7(),"version_name":"自然","locale":"en-GB","audio_asset_id":Uuid::now_v7()});
    let link = json!({"id":Uuid::now_v7(),"source_segments":[{"start":0,"end":3,"surface":"far"}],"target_word_id":Uuid::now_v7(),"target_pos_id":Uuid::now_v7(),"target_form_id":Uuid::now_v7(),"target_variant_id":Uuid::now_v7(),"target_dialect":"common"});
    for index in 0..=fields.len() + 2 {
        let mut owner = json!({"voice_profile":{"voices":[version]}});
        let expected = if let Some(field) = fields.get(index) {
            for name in &fields[index..] {
                owner[*name] = rich(*name);
            }
            owner["name_en"] = json!("name");
            owner["dict_phonetic"] = json!("phonetic");
            *field
        } else if index == fields.len() {
            owner["name_en"] = json!("name");
            owner["dict_phonetic"] = json!("phonetic");
            "name"
        } else if index == fields.len() + 1 {
            owner["dict_phonetic"] = json!("phonetic");
            "phonetic"
        } else {
            ""
        };
        owner["reading_links"] = json!([link]);
        let mut expected_links = json!([link]);
        if index == 0 {
            owner["form_links"] = json!([]);
            expected_links = json!([]);
        } else if index == 1 {
            owner["form_links"] = serde_json::Value::Null;
            expected_links = json!([]);
        }
        let source = source_at(&owner, "").unwrap();
        let source_json = serde_json::to_value(&source).unwrap();
        assert_eq!(source_json["content"], rich(expected));
        assert_eq!(source_json["form_links"], expected_links);
        let refs = references(&owner).unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(serde_json::to_value(&refs[0].source).unwrap(), source_json);
    }
    let invalid =
        json!({"content":null,"value":rich("fallback"),"voice_profile":{"voices":[version]}});
    assert!(source_at(&invalid, "").is_err());
    assert!(references(&invalid).is_err());
}

#[test]
fn new_regions_reject_direct_phonemes_and_defer_links_until_actual_reading_is_resolved() {
    let text = json!({"version":2,"text":"hello","annotations":[]});
    let natural: GeneratedSpeechSource =
        serde_json::from_value(json!({"kind":"text","content":text})).unwrap();
    for locale in ["en-AU", "en-NZ", "en-CA", "en-IN"] {
        natural.validate_locale(locale).unwrap();
        for source in [
            json!({"kind":"phoneme","content":text,"alphabet":"ipa","phoneme":"həˈləʊ","phoneme_locale":"en-GB"}),
            json!({"kind":"text","content":{"version":2,"text":"hello","annotations":[{"type":"phoneme","start":0,"end":5,"alphabet":"ipa","phoneme":"həˈləʊ"}]}}),
        ] {
            let source: GeneratedSpeechSource = serde_json::from_value(source).unwrap();
            assert!(source.validate_locale(locale).is_err(), "{locale}");
        }
    }
    let source: GeneratedSpeechSource = serde_json::from_value(json!({"kind":"phoneme","content":text,"alphabet":"ipa","phoneme":"həˈləʊ","phoneme_locale":"en-GB"})).unwrap();
    source.validate_locale("en-GB").unwrap();
    assert!(source.validate_locale("en-US").is_err());
}

#[sqlx::test]
async fn historical_self_links_use_supplied_forms_and_external_links_hold_a_share_lock(
    pool: sqlx::PgPool,
) {
    use crate::admin::{AdminRepository, AdminRole, NewAdmin};
    let actor = Uuid::now_v7();
    AdminRepository::new(pool.clone())
        .create(NewAdmin {
            id: actor,
            phone: format!("voice-history-{actor}"),
            display_name: "voice history".into(),
            password_hash: "hash".into(),
            role: AdminRole::SuperAdmin,
            must_change_password: false,
            created_by_admin_id: None,
        })
        .await
        .unwrap();
    let entry = Uuid::now_v7();
    let pos = Uuid::now_v7();
    let form = Uuid::now_v7();
    let variant = Uuid::now_v7();
    let forms = |phoneme: &str| json!({"pos":[{"pos_id":pos,"pos":"noun","form_groups":[],"forms":[{"id":form,"form_type":"base","regional_variants":{"mode":"common","common":{"id":variant,"dialect":"common","spelling":"far","origin":"manual","pronunciations":[{"id":Uuid::now_v7(),"dict_phonetic":"","actual_pron":"","synthesis":{"alphabet":"ipa","ipa":"","ups":"","uk":{"ipa":phoneme,"ups":""}}}]}}}]}]});
    let historical = serde_json::from_value(forms("fɑː")).unwrap();
    sqlx::query("INSERT INTO lexicon.entries(id,content_schema_version,language,kind,revision,detection_snapshot,created_by_admin_id,updated_by_admin_id) VALUES($1,3,'en','word',1,'{}',$2,$2)").bind(entry).bind(actor).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO lexicon.entry_editor_projection(entry_id,forms,meanings,rebuilt_revision) VALUES($1,$2,'{\"sense_groups\":[],\"pos\":[]}',1)").bind(entry).bind(forms("fɑɹ")).execute(&pool).await.unwrap();
    let source: GeneratedSpeechSource = serde_json::from_value(json!({"kind":"text","content":{"version":2,"text":"far","annotations":[]},"form_links":[{"id":Uuid::now_v7(),"source_segments":[{"start":0,"end":3,"surface":"far"}],"target_word_id":entry,"target_pos_id":pos,"target_form_id":form,"target_variant_id":variant,"target_dialect":"common"}]})).unwrap();
    let mut tx = pool.begin().await.unwrap();
    let resolved = source
        .resolve_with_forms(&mut tx, "en-GB", Some((entry, &historical)), None)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(resolved).unwrap()["annotations"][0]["phoneme"],
        "fɑː"
    );
    let current = source.resolve(&mut tx, "en-GB").await.unwrap();
    assert_eq!(
        serde_json::to_value(current).unwrap()["annotations"][0]["phoneme"],
        "fɑɹ"
    );
    let mut writer = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL lock_timeout='50ms'")
        .execute(&mut *writer)
        .await
        .unwrap();
    let blocked = sqlx::query("UPDATE lexicon.entries SET revision=revision+1 WHERE id=$1")
        .bind(entry)
        .execute(&mut *writer)
        .await
        .unwrap_err();
    assert_eq!(
        blocked
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("55P03")
    );
    writer.rollback().await.unwrap();
    tx.rollback().await.unwrap();
}

#[test]
fn publication_reference_uses_source_phoneme_locale_not_selected_voice_locale() {
    let owner = json!({"synthesis":{"uk":{"ipa":"həˈləʊ","ups":"","ipa_speech":{"content":{"version":2,"text":"hello","annotations":[]},"voice_profile":{"voices":[{"voice_id":"aria","enabled":true,"rate_percent":0,"version_id":Uuid::now_v7(),"version_name":"错误口音","locale":"en-US","audio_asset_id":Uuid::now_v7()}]}}}}});
    let refs = references(&owner).unwrap();
    assert_eq!(refs.len(), 1);
    assert!(
        refs[0]
            .source
            .validate_locale(refs[0].setting.locale.unwrap().as_str())
            .is_err()
    );
}

#[test]
fn ipa_reference_ignores_neighboring_ups_word_data_and_accepts_absent_profiles() {
    let source = json!({"version":2,"text":"hello","annotations":[]});
    let version = json!({"version_id":Uuid::now_v7(),"version_name":"自然","locale":"en-GB","voice_id":"sonia","enabled":true,"rate_percent":0,"audio_asset_id":Uuid::now_v7()});
    let owner = json!({"id":Uuid::now_v7(),"voice_profile":null,"synthesis":{"uk":{"ipa":"həˈləʊ","ups":"HH AH L OW","ups_words":[{"text":"hello","phoneme":"HH AH L OW"}],"ipa_speech":{"content":source,"voice_profile":{"voices":[version]}}}}});
    let refs = references(&owner).unwrap();
    assert_eq!(refs.len(), 1);
    let request: GeneratedSpeechSource = serde_json::from_value(
        json!({"kind":"phoneme","content":source,"alphabet":"ipa","phoneme":"həˈləʊ"}),
    )
    .unwrap();
    assert_eq!(
        refs[0].source.canonical().unwrap(),
        request.canonical().unwrap()
    );
}

#[test]
fn effective_parameters_preserve_storage_and_hash_only_supported_sound_controls() {
    use super::{
        SpeechOptions, SynthesisRequest, Voice,
        generated::{effect_hash, effective_setting},
    };
    let raw: crate::lexicon::dto::VoiceSettingV3 = serde_json::from_value(json!({"voice_id":"flash","enabled":true,"rate_percent":-27,"pitch_semitones":3,"volume_percent":65,"style":"cheerful","style_degree":1.2,"role":"Girl"})).unwrap();
    let voice = Voice::new(
        "azure",
        "en-US-Tiana:DragonHDFlashLatestNeural",
        "en-US",
        vec![],
    )
    .unwrap();
    let effective = effective_setting(&raw, &voice);
    assert_eq!(raw.rate_percent, -27);
    assert_eq!(raw.volume_percent, Some(65));
    assert_eq!(effective.rate_percent, 0);
    assert_eq!(effective.volume_percent, None);
    assert_eq!(effective.style, None);
    assert_eq!(effective.role, None);
    let content: crate::lexicon::dto::RichTextV2 =
        serde_json::from_value(json!({"version":2,"text":"hello","annotations":[]})).unwrap();
    let make = |setting: &crate::lexicon::dto::VoiceSettingV3| {
        SynthesisRequest::new(
            voice.clone(),
            SpeechOptions::new(
                &voice,
                setting.style.clone(),
                setting.rate_percent,
                setting.pitch_semitones.unwrap_or(0),
                setting.volume_percent.unwrap_or(100),
            )
            .unwrap(),
            content.clone(),
        )
        .unwrap()
    };
    assert_eq!(
        effect_hash(&make(&effective), "v1").unwrap(),
        effect_hash(
            &make(&effective_setting(
                &serde_json::from_value(
                    json!({"voice_id":"flash","enabled":true,"rate_percent":10,"volume_percent":20})
                )
                .unwrap(),
                &voice
            )),
            "v1"
        )
        .unwrap()
    );
    let marked = serde_json::from_value(json!({"version":2,"text":"hello","annotations":[{"type":"pause","at":5,"duration_ms":500}]})).unwrap();
    assert!(
        SynthesisRequest::new(
            voice.clone(),
            SpeechOptions::new(&voice, None, 0, 0, 100).unwrap(),
            marked
        )
        .is_err()
    );
}

#[test]
fn legacy_reading_markup_uses_the_same_spoken_emphasis_as_the_editor() {
    let owner = json!({"dict_phonetic":"read aloud","dict_phonetic_rich":{
        "version":1,"text":"read aloud","spans":[{"type":"bold","start":0,"end":4}],"liaisons":[]
    }});
    let source = serde_json::to_value(source_at(&owner, "").unwrap()).unwrap();
    assert_eq!(
        source["content"],
        json!({"version":2,"text":"read aloud","annotations":[{"type":"emphasis","start":0,"end":4,"level":"strong"}]})
    );
}
