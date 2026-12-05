DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM learning_tasks WHERE question_type = 'choice_en_to_zh')
        OR EXISTS (SELECT 1 FROM learning_runs WHERE question_type = 'choice_en_to_zh')
        OR EXISTS (SELECT 1 FROM learning_completions WHERE question_type = 'choice_en_to_zh') THEN
        RAISE EXCEPTION 'cannot roll back meaning-choice practice while its records exist';
    END IF;
END $$;

ALTER TABLE learning_tasks DROP CONSTRAINT learning_tasks_question_type_check;
ALTER TABLE learning_tasks ADD CONSTRAINT learning_tasks_question_type_check
    CHECK (question_type IN ('spelling_zh_to_en', 'choice_zh_to_en', 'handwriting_zh_to_en'));
ALTER TABLE learning_runs DROP CONSTRAINT learning_runs_question_type_check;
ALTER TABLE learning_runs ADD CONSTRAINT learning_runs_question_type_check
    CHECK (question_type IN ('spelling_zh_to_en', 'choice_zh_to_en', 'handwriting_zh_to_en'));
ALTER TABLE learning_completions DROP CONSTRAINT learning_completions_question_type_check;
ALTER TABLE learning_completions ADD CONSTRAINT learning_completions_question_type_check
    CHECK (question_type IN ('spelling_zh_to_en', 'choice_zh_to_en', 'handwriting_zh_to_en'));
ALTER TABLE learning_tasks DROP CONSTRAINT learning_tasks_check1;
ALTER TABLE learning_tasks ADD CONSTRAINT learning_tasks_check1
    CHECK (choice_policy IS NULL OR (
        choice_policy IN ('strict_tiered_v1', 'mixed_tiered_v1') AND question_type = 'choice_zh_to_en'
    ));
