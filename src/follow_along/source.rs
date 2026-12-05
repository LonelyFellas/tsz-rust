use super::dto::{FollowAlongLocale, FollowAlongMeaning, FollowAlongQuestion};
use crate::{
    dictionary::{dto::DictionaryEntry, service::frozen_form_audio},
    error::AppError,
    learning_tasks::repository::Tx,
    lexicon::dto::{Dialect, WordEntryKindV3},
    wordlists::service::VISIBLE_OWNER,
};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use std::collections::HashMap;
use uuid::Uuid;

pub const MAX_QUESTIONS: usize = 10;

#[derive(Deserialize, Serialize)]
pub struct Snapshot {
    pub word: String,
    part_of_speech: Option<String>,
    ipa: Option<String>,
    pub locale: FollowAlongLocale,
    meanings: Vec<FollowAlongMeaning>,
}

#[derive(sqlx::FromRow)]
pub struct Question {
    pub id: Uuid,
    pub position: i32,
    entry_id: Uuid,
    membership_id: Uuid,
    publication_id: Uuid,
    form_id: Uuid,
    asset_id: Uuid,
    pub snapshot: Json<Snapshot>,
}

impl Question {
    pub fn view(self, content_available: bool) -> FollowAlongQuestion {
        let Snapshot {
            word,
            part_of_speech,
            ipa,
            locale,
            meanings,
        } = self.snapshot.0;
        FollowAlongQuestion {
            id: self.id,
            position: self.position,
            word: if content_available {
                word
            } else {
                String::new()
            },
            part_of_speech: part_of_speech.filter(|_| content_available),
            ipa: ipa.filter(|_| content_available),
            locale,
            meanings: if content_available {
                meanings
            } else {
                Vec::new()
            },
            content_available,
        }
    }
}

/// Owners can use private lists. Other learners can use the current public generation.
/// Account locks are already held by learning_tasks::repository::begin.
pub async fn list_generation(
    tx: &mut Tx<'_>,
    user: Uuid,
    list: Uuid,
) -> Result<Option<Option<i64>>, AppError> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT CASE WHEN w.owner_user_id=$2 THEN NULL ELSE w.learning_public_generation END
         FROM wordlists w LEFT JOIN users u ON u.id=w.owner_user_id
         WHERE w.id=$1 AND w.deleted_at IS NULL AND (w.owner_user_id=$2 OR w.state='published')
           AND {VISIBLE_OWNER} FOR SHARE OF w"
    )))
    .bind(list)
    .bind(user)
    .fetch_optional(&mut **tx)
    .await
    .map_err(AppError::internal)
}

pub async fn candidates(
    tx: &mut Tx<'_>,
    list: Uuid,
    locale: FollowAlongLocale,
) -> Result<Vec<Question>, AppError> {
    let members: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT i.entry_id,i.learning_membership_id FROM wordlist_items i
         JOIN lexicon_next.entries e ON e.id=i.entry_id
         WHERE i.wordlist_id=$1 AND e.kind='word' AND e.status='published' AND e.target_language='en'
         ORDER BY i.position",
    )
    .bind(list)
    .fetch_all(&mut **tx)
    .await
    .map_err(AppError::internal)?;
    let ids: Vec<_> = members.iter().map(|&(entry, _)| entry).collect();
    let published = crate::dictionary::service::entries(tx, &ids).await?;
    let memberships: HashMap<_, _> = members.into_iter().collect();
    Ok(published
        .into_iter()
        .filter_map(|entry| {
            let membership = memberships.get(&entry.content.entry_id)?;
            snapshot(entry, *membership, locale)
        })
        .enumerate()
        .map(|(position, mut q)| {
            q.position = position as i32 + 1;
            q
        })
        .collect())
}

fn snapshot(
    entry: DictionaryEntry,
    membership_id: Uuid,
    locale: FollowAlongLocale,
) -> Option<Question> {
    if entry.content.kind != WordEntryKindV3::Word {
        return None;
    }
    let dialect = match locale {
        FollowAlongLocale::EnGb => Dialect::Uk,
        FollowAlongLocale::EnUs => Dialect::Us,
    };
    for pos in &entry.content.pos {
        for form in pos
            .forms
            .iter()
            .flatten()
            .filter(|form| form.form_type == "base")
        {
            let Some(variant) = form
                .variants
                .iter()
                .find(|variant| variant.dialect == dialect || variant.dialect == Dialect::Common)
            else {
                continue;
            };
            let pronunciation = variant.pronunciations.iter().find_map(|pronunciation| {
                entry
                    .audio
                    .iter()
                    .find(|audio| {
                        audio.target_id == pronunciation.id && audio.locale == locale.as_str()
                    })
                    .map(|audio| (pronunciation, audio))
            });
            let (ipa, asset_id) = match pronunciation {
                Some((pronunciation, audio)) => {
                    (Some(pronunciation.dict_phonetic.clone()), audio.asset_id)
                }
                None => {
                    let Some(audio) = entry.audio.iter().find(|audio| {
                        audio.target_id == variant.id && audio.locale == locale.as_str()
                    }) else {
                        continue;
                    };
                    (
                        variant
                            .pronunciations
                            .first()
                            .map(|row| row.dict_phonetic.clone()),
                        audio.asset_id,
                    )
                }
            };
            if variant.spelling.trim().is_empty() {
                continue;
            }
            let mut meanings: Vec<FollowAlongMeaning> = Vec::new();
            for definition in pos
                .senses
                .iter()
                .filter(|sense| form.sense_ids.contains(&sense.id))
                .flat_map(|sense| &sense.definitions)
                .filter(|definition| definition.definition_mode == "zh_definition")
            {
                for row in &definition.texts {
                    let text = row.content.text().trim();
                    if !text.is_empty() && !meanings.iter().any(|meaning| meaning.text == text) {
                        meanings.push(FollowAlongMeaning {
                            text: text.to_owned(),
                            cefr: (!definition.level.is_empty()).then(|| definition.level.clone()),
                        });
                    }
                }
            }
            return Some(Question {
                id: Uuid::now_v7(),
                position: 0,
                entry_id: entry.content.entry_id,
                membership_id,
                publication_id: entry.content.publication_id,
                form_id: form.id,
                asset_id,
                snapshot: Json(Snapshot {
                    word: variant.spelling.clone(),
                    part_of_speech: pos.label.clone().or_else(|| Some(pos.pos.clone())),
                    ipa: ipa.filter(|text| !text.is_empty()),
                    locale,
                    meanings,
                }),
            });
        }
    }
    None
}

pub async fn insert(tx: &mut Tx<'_>, run: Uuid, question: Question) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO follow_along_questions(id,run_id,position,entry_id,membership_id,publication_id,form_id,asset_id,snapshot)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(question.id)
    .bind(run)
    .bind(question.position)
    .bind(question.entry_id)
    .bind(question.membership_id)
    .bind(question.publication_id)
    .bind(question.form_id)
    .bind(question.asset_id)
    .bind(question.snapshot)
    .execute(&mut **tx)
    .await
    .map_err(AppError::internal)?;
    Ok(())
}

/// A republish can change the dictionary's latest content. The frozen release
/// still supplies the prompt and asset while its entry and list membership remain visible.
pub async fn audio_key(
    tx: &mut Tx<'_>,
    user: Uuid,
    wordlist: Uuid,
    generation: Option<i64>,
    q: &Question,
) -> Result<Option<String>, AppError> {
    if list_generation(tx, user, wordlist).await? != Some(generation) {
        return Ok(None);
    }
    let public_entry =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM lexicon_next.entries WHERE id=$1 FOR SHARE")
            .bind(q.entry_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(AppError::internal)?;
    if public_entry.is_none() {
        return Ok(None);
    }
    let member: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM wordlist_items i
           JOIN lexicon_next.dictionary_publications p ON p.entry_id=i.entry_id
           WHERE i.wordlist_id=$1 AND i.entry_id=$2 AND i.learning_membership_id=$3)",
    )
    .bind(wordlist)
    .bind(q.entry_id)
    .bind(q.membership_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(AppError::internal)?;
    if !member
        || !frozen_form_audio(tx, q.entry_id, q.publication_id, q.form_id)
            .await?
            .iter()
            .any(|a| a.asset_id == q.asset_id && a.locale == q.snapshot.locale.as_str())
    {
        return Ok(None);
    }
    sqlx::query_scalar("SELECT object_key FROM lexicon.audio_assets WHERE id=$1 AND reclamation_started_at IS NULL FOR SHARE")
        .bind(q.asset_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(AppError::internal)
}
