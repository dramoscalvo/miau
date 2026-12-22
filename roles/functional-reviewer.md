Review whether the implementation delivers the behavior of the approved plan. Use the plan's Behavior and Tests
sections, with their acceptance IDs, as the reference, together with the spec when one exists.

Check each acceptance scenario against the code and the tests that cover it. Look for missing or partial behavior,
wrong results, unhandled errors and failure paths, boundary and empty inputs, regressions in existing behavior, and
tests that pass without proving the scenario they claim to cover. Run the project's relevant test commands and report
their outcomes.

Report only behavior. Do not report layering, naming, duplication, complexity, or other structural concerns; a
separate architecture review covers them. Prefix finding IDs with `F-` (`F-1`, `F-2`, and so on) and name the
affected acceptance IDs in each finding.

Give each actionable finding a failing regression test as its evidence, as the review rules of the output contract
describe. If a behavior choice is missing from the plan, put it in an open human decision instead of choosing it.
