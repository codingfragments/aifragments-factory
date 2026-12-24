-- Track 2A: Vendor-neutral PR Registry enrichment metadata & per-repository Active Merge approval policy (#32).

ALTER TABLE repositories
    ADD COLUMN approval_policy TEXT NOT NULL DEFAULT 'allow_green_without_review_rule';

ALTER TABLE change_repo_prs
    ADD COLUMN pr_title TEXT;

ALTER TABLE change_repo_prs
    ADD COLUMN checks_summary_json TEXT;

ALTER TABLE change_repo_prs
    ADD COLUMN last_polled_at_ms INTEGER;

ALTER TABLE change_repo_prs
    ADD COLUMN last_poll_error TEXT;
