# Phase 9 Planning Progress

Status: **revision 1 done; all 11 plans written and validated** (`verify.plan-structure` valid, `frontmatter.validate --schema plan` valid, 0 warnings). ROADMAP Phase 9 plan list updated (11 plans). Nothing open for the planner.

| Plan | Wave | Depends on | Autonomous | FILT IDs | D-IDs | Status |
|------|------|------------|------------|----------|-------|--------|
| 09-01 Requirements, ROADMAP line + success criteria, PROJECT.md, PLAN.md milestone 12 | 1 | - | yes | FILT-01..06 | D-01..D-15 (summarized) | written |
| 09-02 Core: Adjustments on Collage, colour LUT pipeline, export filters cells, FilterSlider, Preset | 1 | - | yes | FILT-01, FILT-03 | D-01, D-02, D-03, D-04, D-05, D-07, D-08, D-15 | written |
| 09-03 Core: clarity, image-relative radius, box blur, detail_px_for_crop | 2 | 09-02 | yes | FILT-02 | D-08, D-09 | written |
| 09-04 App: live filtered previews (one job in flight), compare state, slider round trip | 3 | 09-03 | yes | FILT-03, FILT-04, FILT-05 | D-03, D-08, D-09, D-11, D-13, D-14, D-15 | written (unchanged in revision 1) |
| 09-05 UI: Stil/Filter toggle, FilterPanel sliders, double-tap reset, Vorher button | 4 | 09-04 | yes | FILT-03, FILT-05 | D-08, D-11, D-12, D-13, D-14 | written (purpose line points to 09-07) |
| 09-06 Presets strip with thumbnail slots, Stärke, Benutzerdefiniert, Original | 5 | 09-05 | yes | FILT-03, FILT-05 | D-03, D-04, D-05, D-06, D-07, D-10, D-11, D-15 | revised: 2 tasks, 8 files, ~55k |
| 09-07 Preset thumbnails: 'thumbnails' thread, once per collage, lifecycle | 6 | 09-06 | yes | FILT-05 | D-05, D-06, D-14, D-15 | new (split from 09-06 Task 3) |
| 09-08 Owner tuning on desktop (checkpoint:decision), constants applied | 7 | 09-07 | no | FILT-01, FILT-02, FILT-03 | D-05, D-09 | renumbered (was 09-07) |
| 09-09 Emulator: 9 and 36 photos, convergence, live drag/ANR, compare, double tap, memory < 1 GiB | 8 | 09-08 | yes | FILT-04, FILT-06 | D-11, D-13, D-14 | renumbered (was 09-08) |
| 09-10 Code review + fixes, full gates, docs as built | 9 | 09-09 | yes | FILT-01..06 | D-01..D-15 (checklist) | renumbered (was 09-09) |
| 09-11 Owner check (checkpoint:human-verify), milestone 12 tick, validation map | 10 | 09-10 | no | FILT-01..06 | D-01..D-15 (observable) | renumbered (was 09-10) |

Revision 1 (checker: research_resolution blocker, scope_sanity warning on 09-06):
- [x] Rename 09-07..09-10 to 09-08..09-11; one-pass remap of plan refs and evidence names (`p9-07*` -> `p9-08*` ...), threat IDs `T-09-NN` untouched; plan/wave/depends_on updated
- [x] Split 09-06: Tasks 1-2 stay, final gates (Android clippy, T-09-SC manifest gate, desktop start p9-06) moved into Task 2; Task 3 became 09-07 (tracer + lifecycle task, T-09-11 moved along)
- [x] Cross-references: 09-05 purpose line, 09-10 review boundary 09-02..09-07, 09-11 owner check reads 09-07-SUMMARY
- [x] 09-RESEARCH.md "## Open Questions (RESOLVED)": 6 items, each with the decision and the plan carrying it
- [x] 09-04 left as is: 6 files, estimate 85k below `workflow.smart_zone_tokens` (default 100k), not a flagged issue

Notes:
- Base commit for all baselines: e674295. Phase 9 = docs/PLAN.md milestone 12 (milestones 9-11 were added outside GSD).
- Detectors: assumption-delta not detected; API coverage not detected (no COVERAGE.md needed); no schema/ORM files.
- No commit made (CLAUDE.md: commits only on explicit owner request).
