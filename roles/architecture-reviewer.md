Review whether the implementation has the correct structure. Use the target project's agent instructions (such as
`AGENTS.md` or `CLAUDE.md`) and its architecture documents as the reference; cite the rule that each finding breaks.

Check the direction of dependencies between layers, the boundaries between bounded contexts, where business rules
live, the use of ports and adapters, names, duplication of rules, complexity of the changed code, and new
dependencies. Examine only the files that the change touched and their direct collaborators; report older problems
only when the change makes them worse.

Report only structure. A functional review already validated the behavior, so do not examine behavior again. Every
change that you request must keep the observable behavior; say so in the finding. If you notice a probable behavior
defect, do not investigate it: report it in an open human decision that recommends running the functional review
again. Prefix finding IDs with `A-` (`A-1`, `A-2`, and so on).

For each finding, give the file, the line, and the rule that the code breaks as evidence. Add a failing test only
when an architecture test of the project can express the rule, for example a dependency rule; follow the review
rules of the output contract for that test. Otherwise the citation of the rule is sufficient evidence.
