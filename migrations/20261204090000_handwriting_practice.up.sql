ALTER TABLE learning_tasks DROP CONSTRAINT learning_tasks_question_type_check;
ALTER TABLE learning_tasks ADD CONSTRAINT learning_tasks_question_type_check
    CHECK (question_type IN ('spelling_zh_to_en','choice_zh_to_en','handwriting_zh_to_en'));
ALTER TABLE learning_runs DROP CONSTRAINT learning_runs_question_type_check;
ALTER TABLE learning_runs ADD CONSTRAINT learning_runs_question_type_check
    CHECK (question_type IN ('spelling_zh_to_en','choice_zh_to_en','handwriting_zh_to_en'));
ALTER TABLE learning_completions DROP CONSTRAINT learning_completions_question_type_check;
ALTER TABLE learning_completions ADD CONSTRAINT learning_completions_question_type_check
    CHECK (question_type IN ('spelling_zh_to_en','choice_zh_to_en','handwriting_zh_to_en'));
