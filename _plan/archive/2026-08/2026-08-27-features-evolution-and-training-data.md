# Features: Evolution and Training Data

## Goal

Make self-improvement useful without silently changing behavior or claiming to train models.

## Scope

- Keep skill generation as a reviewable candidate workflow by default.
- Validate trajectory schemas, redaction, ratings, and export reproducibility.
- Add candidate promotion, rollback, and retirement tests.
- Document that DPO/RLHF export prepares data but does not perform model training.

## Verification

1. Generated skills are isolated until explicitly approved.
2. Failed or harmful candidates can be rejected and removed.
3. Exported records contain no secrets or unintended project data.
4. Repeating export with unchanged input produces equivalent output.

## Risks

User prompts and tool output may contain sensitive data; retention and deletion controls are required.
