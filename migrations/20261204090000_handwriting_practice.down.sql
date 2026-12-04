DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM learning_tasks WHERE question_type = 'handwriting_zh_to_en')
        OR EXISTS (SELECT 1 FROM learning_runs WHERE question_type = 'handwriting_zh_to_en')
        OR EXISTS (SELECT 1 FROM learning_completions WHERE question_type = 'handwriting_zh_to_en') THEN
        RAISE EXCEPTION 'Handwriting practice records exist; restore the compatible application instead of removing this constraint';
    END IF;
END $$;

ALTER TABLE learning_tasks DROP CONSTRAINT learning_tasks_question_type_check;
ALTER TABLE learning_tasks ADD CONSTRAINT learning_tasks_question_type_check
    CHECK (question_type IN ('spelling_zh_to_en','choice_zh_to_en'));
ALTER TABLE learning_runs DROP CONSTRAINT learning_runs_question_type_check;
ALTER TABLE learning_runs ADD CONSTRAINT learning_runs_question_type_check
    CHECK (question_type IN ('spelling_zh_to_en','choice_zh_to_en'));
ALTER TABLE learning_completions DROP CONSTRAINT learning_completions_question_type_check;
ALTER TABLE learning_completions ADD CONSTRAINT learning_completions_question_type_check
    CHECK (question_type IN ('spelling_zh_to_en','choice_zh_to_en'));
