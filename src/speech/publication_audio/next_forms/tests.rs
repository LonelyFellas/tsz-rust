use super::*;
use serde_json::json;

fn speech() -> Value {
    json!({"content":{"version":2,"text":"read","annotations":[]},"voice_profile":{"voices":[],"dubbing":{"area":"word","uk":{"mode":"inherit"},"us":{"mode":"inherit"}}}})
}

#[test]
fn only_current_sources_schedule_their_own_reading_accent_and_spelling_fallback() {
    let first = Uuid::now_v7();
    let second = Uuid::now_v7();
    let third = Uuid::now_v7();
    let fourth = Uuid::now_v7();
    let variant = Uuid::now_v7();
    let forms = json!({"contents":[{"regional_variants":{"mode":"common","common":{"id":variant,"spelling":"read","spelling_speech":speech(),"pronunciations":[
        {"id":first,"synthesis":{"uk":{"source":"spelling","spelling_speech":speech(),"ipa_speech":speech()},"us":{"source":"ipa","ipa_speech":speech(),"ups_speech":speech()}}},
        {"id":second,"synthesis":{"uk":{"source":"upload","spelling_speech":speech()},"us":{"source":"none","ups_speech":speech()}}},
        {"id":third,"synthesis":{"uk":{"source":"ups","ups_speech":speech()},"us":{"source":"spelling"}}},
        {"id":fourth,"synthesis":{"uk":{"source":"none"},"us":{"source":"spelling"}}}
    ]}}}]});
    let tasks = selections(&forms);
    assert_eq!(
        tasks
            .iter()
            .map(|t| (
                t.owner,
                t.reading,
                t.side,
                t.path.rsplit('/').next().unwrap()
            ))
            .collect::<Vec<_>>(),
        [
            (first, first, "uk", "spelling_speech"),
            (first, first, "us", "ipa_speech"),
            (third, third, "uk", "ups_speech"),
            (variant, third, "us", "spelling_speech")
        ]
    );
}

#[test]
fn legacy_source_and_recordings_are_resolved_per_accent() {
    let v = Uuid::now_v7();
    let p = Uuid::now_v7();
    let forms = json!({"contents":[{"regional_variants":{"mode":"common","common":{"id":v,"spelling":"read","spelling_speech":speech(),"pronunciations":[
        {"id":p,"synthesis":{"alphabet":"ups","uk":{"ups_speech":speech()},"us":{"ups_speech":speech()}},"audio_assets":[{"locale":"en-GB","is_default":true}]},
        {"id":Uuid::now_v7(),"synthesis":{"use_spelling":true},"audio_assets":[{"locale":"en-US"}]}
    ]}}}]});
    let tasks = selections(&forms);
    assert_eq!(
        tasks
            .iter()
            .map(|t| (t.owner, t.side, t.path.rsplit('/').next().unwrap()))
            .collect::<Vec<_>>(),
        [(p, "us", "ups_speech"), (v, "uk", "spelling_speech")]
    );
}

fn setting(voice: &str, locale: &str) -> VoiceSettingV3 {
    serde_json::from_value(json!({"voice_id":voice,"enabled":true,"rate_percent":0,"locale":locale,"version_id":Uuid::now_v7(),"version_name":"测试"})).unwrap()
}

#[test]
fn retry_identity_uses_the_persistent_reading_not_the_position_or_saved_asset() {
    let entry = Uuid::now_v7();
    let reading = Uuid::now_v7();
    let mut selection = Selection {
        path: "/contents/0".into(),
        side: "uk",
        kind: "ipa_speech",
        owner: reading,
        reading,
        initial_speech: None,
        initial_candidate: None,
        spelling: "read".into(),
        reading_number: 1,
    };
    let source = serde_json::from_value(
        json!({"kind":"text","content":{"version":2,"text":"read","annotations":[]}}),
    )
    .unwrap();
    let mut voice = setting("a", "en-GB");
    let key = request_id(entry, &selection, &source, &voice, &[1]).unwrap();
    selection.path = "/contents/9".into();
    voice.audio_asset_id = Some(Uuid::now_v7());
    assert_eq!(
        request_id(entry, &selection, &source, &voice, &[1]).unwrap(),
        key
    );
    assert_ne!(
        request_id(entry, &selection, &source, &voice, &[2]).unwrap(),
        key
    );
    assert_ne!(
        request_id(Uuid::now_v7(), &selection, &source, &voice, &[1]).unwrap(),
        key
    );
    selection.owner = Uuid::now_v7();
    assert_ne!(
        request_id(entry, &selection, &source, &voice, &[1]).unwrap(),
        key
    );
}

#[test]
fn frozen_voice_order_matches_the_effective_pool_and_replaces_obsolete_cached_audio() {
    let us = setting("us", "en-US");
    let mut old = setting("obsolete", "en-GB");
    old.audio_asset_id = Some(Uuid::now_v7());
    let mut profile: VoiceProfileV3 = serde_json::from_value(json!({"voices":[old,us]})).unwrap();
    let one = setting("first", "en-GB");
    let two = setting("second", "en-GB");
    freeze_side(
        &mut profile,
        AccentGroup::Uk,
        vec![one.clone(), two.clone()],
    );
    assert_eq!(profile.voices, vec![us, one, two]);
}

#[test]
fn explicit_and_legacy_phonemes_without_speech_owners_are_scheduled() {
    let reading = Uuid::now_v7();
    let mut forms = json!({"contents":[{"regional_variants":{"common":{"id":Uuid::now_v7(),"spelling":"read","pronunciations":[
        {"id":reading,"synthesis":{"uk":{"source":"ipa","ipa":"riːd"},"us":{"source":"ups","ups":"R IY D"}}},
        {"id":Uuid::nil(),"dict_phonetic":"legacy","synthesis":{"alphabet":"ipa","ipa":"old","uk":{"ipa":"old"},"us":{"ipa":"old"}}}
    ]}}}]});
    let mut tasks = selections(&forms);
    assert_eq!(
        tasks
            .iter()
            .map(|t| (t.owner, t.side, t.kind))
            .collect::<Vec<_>>(),
        [
            (reading, "uk", "ipa_speech"),
            (reading, "us", "ups_speech"),
            (Uuid::nil(), "uk", "ipa_speech"),
            (Uuid::nil(), "us", "ipa_speech")
        ]
    );
    for (task, (locale, phone)) in tasks
        .iter_mut()
        .zip([("en-GB", "riːd"), ("en-US", "R IY D")])
    {
        task.initialize(&mut forms).unwrap();
        let source = serde_json::to_value(
            source_at_for_accent(&forms, &task.path, Some(task.accent())).unwrap(),
        )
        .unwrap();
        assert_eq!(source["phoneme_locale"], locale);
        assert_eq!(source["phoneme"], phone);
        assert_eq!(source["content"]["text"], "read");
    }
}

#[test]
fn failed_reading_identifies_spelling_side_source_and_actionable_cause() {
    let reading = Uuid::now_v7();
    let forms = json!({"contents":[{"regional_variants":{"common":{"id":Uuid::now_v7(),"spelling":"read","pronunciations":[{"id":reading,"synthesis":{"uk":{"source":"none"},"us":{"source":"ups","ups":"R EH D","ups_speech":speech()}}}]}}}]});
    let task = selections(&forms).remove(0);
    let error = task.locate(invalid());
    let issue = error.first_field_issue().unwrap();
    assert_eq!(issue.node_id, reading);
    for detail in ["read", "美式", "UPS", "配音内容或参数无效"] {
        assert!(issue.message.contains(detail), "{}", issue.message);
    }
}

#[test]
fn legacy_top_level_phonemes_keep_their_recorded_locale() {
    let reading = Uuid::now_v7();
    let mut forms = json!({"contents":[{"regional_variants":{"common":{
        "id":Uuid::now_v7(),"spelling":"read","pronunciations":[{
            "id":reading,"synthesis":{"alphabet":"ipa","ipa":"riːd","ipa_locale":"en-GB","ups":"R IY D","ups_locale":"en-GB","ups_words":[{"text":"read","phoneme":"R IY D"}],"use_spelling":false}
        }]
    }}}]});
    let mut tasks = selections(&forms);
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].side, "uk");
    tasks[0].initialize(&mut forms).unwrap();
    let source = serde_json::to_value(
        source_at_for_accent(&forms, &tasks[0].path, Some(tasks[0].accent())).unwrap(),
    )
    .unwrap();
    assert_eq!(source["phoneme"], "riːd");
    assert_eq!(source["phoneme_locale"], "en-GB");
    let candidate = &forms["contents"][0]["regional_variants"]["common"]["pronunciations"][0]["synthesis"]
        ["uk"];
    assert_eq!(candidate["ups"], "R IY D");
    assert_eq!(candidate["ups_words"][0]["phoneme"], "R IY D");
}
