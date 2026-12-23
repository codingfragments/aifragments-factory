-- PR 0: Persist durable plain-English `intervention_reason` on `runs` and `stage_attempts`
-- whenever the coordinator quarantines a Run or StageAttempt into `needs_intervention`,
-- plus `recovery_context_json` on `stage_attempts` so deferred FIFO launches and crash
-- restarts preserve controller/retry prompts and corrective guidance verbatim.

ALTER TABLE runs ADD COLUMN intervention_reason TEXT;
ALTER TABLE stage_attempts ADD COLUMN intervention_reason TEXT;
ALTER TABLE stage_attempts ADD COLUMN recovery_context_json TEXT;
