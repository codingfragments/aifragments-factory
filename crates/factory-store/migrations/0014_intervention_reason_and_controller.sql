-- PR 0: Persist durable plain-English `intervention_reason` on `runs` and `stage_attempts`
-- whenever the coordinator quarantines a Run or StageAttempt into `needs_intervention`,
-- supporting operator intervention UI and offside `factory-controller` autofix tasks.

ALTER TABLE runs ADD COLUMN intervention_reason TEXT;
ALTER TABLE stage_attempts ADD COLUMN intervention_reason TEXT;
