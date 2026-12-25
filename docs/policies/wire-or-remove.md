# Wire-or-Remove Policy

[Home](../../README.md) > [policies](./README.md) > **Wire-or-Remove Policy**

## Contents

- [The order](#the-order)
- [Recording the decision](#recording-the-decision)
- [Not a licence](#not-a-licence)

`AGENTS.md` §4 states the rule in one bullet; this page carries the decision itself. It exists because the same evidence produced opposite, both-correct calls thirty-four minutes apart, and neither call was derivable from the sentence "connect dead-but-useful code, delete the rest".

The unit of decision is a **claim**, not a file. A claim is any statement outside the dead code that a capability exists: a sentence in `docs/`, a config schema or key, a `ClientMethod` in `kervan-core/src/ipc/router.rs` plus its `ts-ipc` counterpart, a gateway surface, a tool's `prompt()`, a test name. A claim with nothing serving it is a standing lie — the model reads it, the operator trusts it, and neither can tell it is empty.

## The order

Apply the arms top to bottom; the **first one whose condition holds wins**. The order is not stylistic — it is the only thing that makes the rule decide the same way for two people reading the same tree.

| #   | Arm                    | Condition                                                                                                                                                                               | Action                                                                                 |
| --- | ---------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------- |
| 1   | **Delete**             | nothing outside the code claims the capability, and no live path needs it                                                                                                               | delete the code; the only evidence to record is the grep proving no claim exists       |
| 2   | **Leave it**           | the docs mark the surface reserved in a commit older than this PR, the item is compiler-reachable (`pub` API, constructed variant), and removal breaks configuration a user can persist | touch neither; say so in the PR                                                        |
| 3   | **Port and delete**    | the claim is real, and this code is a **second implementation** of a job a live path already owns — nothing calls this module while a sibling path serves the same capability           | port the load-bearing fraction into that path, wire it, delete the husk in the same PR |
| 4   | **Retract and delete** | the claim is false — a stub returning constants, a success-returning no-op, a test naming a non-feature, a doc for a surface deleted earlier                                            | correct the claim in the same commit (Documentation Parity), then delete               |
| 5   | **Wire** (default)     | the claim is real and merely unfinished                                                                                                                                                 | build it on a real entry point and add the test that fails when the wire is cut        |

Arm 2 before arm 3 matters: a reserved surface stays even when its container looks like a duplicate, because the operator has already decided to park it. Arm 3 before arm 5 matters: arm 3 applies only to a _second_ implementation competing with a live one — never to the implementation itself.

That distinction is the difference between the two worked precedents. `ModelRouter` was the only router; it was unconfigured, so the claim was unfinished (arm 5). `engine/permission_gate/` was a second permission engine beside a live one, so the module was the wrong container (arm 3). The mechanical test is whether a sibling path already serves the same capability, not whether a live path exists somewhere nearby.

### Arm 1 — nothing claims it

The leftover helper, the alternative implementation nobody adopted, the refactor's abandoned half. There is no claim to settle, so nothing to wire and nothing to retract. Delete.

### Arm 2 — reserved, and the reservation is older than the PR

Three conjuncts, all required:

- **The reservation predates the PR.** `git log -S` on the "reserved" wording must show it landing in a merged commit other than this one. A reservation minted inside the PR that relies on it is not a decision, it is an escape hatch, and it converts every arm above into "leave it".
- **The item is compiler-reachable.** `pub` API surface, a constructed enum variant. An unused private item trips `dead_code` under `clippy -- -D warnings`, and `#[allow(dead_code)]` is banned, so for private code the choice is genuinely between wiring and deleting — this arm cannot apply.
- **Removal breaks something a user already holds.** A deserializable spec key, a persisted config value, a documented behaviour an operator may have sitting in `~/.kervan/config.json`.

A doc marking something "reserved" while a live entry point accepts it and answers success is **not** this arm — that is arm 4. A reservation is a statement that the work is not built; a success-returning no-op is a statement that it is.

Worked case: `TriggerSpec::Wake` (`kervan-core/src/engine/fixture/spec.rs:181-233`, definition through the `Deserialize` impl) deserializes out of an operator's fixture file and is documented as reserved (`docs/INTERNALS.md:1253`, `.kervan/skills/fixture-authoring/SKILL.md:20`), a reservation that landed in `4ada32db` (2026-10-17), months before this page. The only live caller that queues a trigger is `notify_mailbox_delivered` (`engine/fixture/globals.rs:41-61`), and it queues `MailboxDelivered`; `FixtureEngine::queue_trigger` (`engine/fixture/engine/mod.rs:371`) can queue any trigger but has no live caller outside tests. Nothing accepts `{"wake":{}}` and lies about it. Leave it.

### Arm 3 — the code is a second implementation

A claim can be true while the container is wrong. That is the two-engines-for-one-job shape: someone must reconcile them later, and whoever does will not know which one the docs meant.

Worked case: at `622a1ffb^`, `engine/permission_gate/` (1672 LOC) published a `*.env` / `.git/*` / `*/.ssh/*` auto-deny table in `docs/PERMISSIONS.md` §6 and was constructed by nothing, while `permissions/manager.rs` evaluated every live permission decision. The claim was real; the container was a parallel engine. `622a1ffb` (#648) ported the path-deny rules into `permissions/path_deny.rs`, wired them into the live check, and deleted the rest — port and delete, in one commit. Wiring the engine instead would have produced two answers to one question.

### Arm 4 — the claim is false

A surface can be wired, reachable, and still not do what its doc says. Correcting the doc is part of the fix, not a follow-up: Documentation Parity (`AGENTS.md` §4) makes the retraction atomic with the deletion, which is why "delete it and the promise stays standing" is not a real risk in this repo.

Worked case: `handle_model_stats` was a dead handler with no `ClientMethod` and no caller; `50f62997` (#658) deleted it and `docs/FEATURES.md:249` now records "`modelStats` was removed as dead surface". Wiring it would have shipped fabricated numbers.

Worked case (the no-op shape, now resolved): `PermissionMode::Auto` was documented as reserved (`docs/PERMISSIONS.md:83,92` at the time) while `permissions.setMode` accepted `"auto"`, persisted it and answered success, and `check_permission` had no `Auto` arm — so it fell through to `Ask`. The reservation did not hold, so arm 2 did not apply. Arm 4 followed: #691 removed the variant from the enum, the config parser and the docs, and #692 refused every unsupported string at the wire instead of substituting `Default`, with `shared_client::permissions_mode::tests` failing if the fallback returns. A reservation that describes what the code does not do is a claim, and claims get retracted.

### Arm 5 — wire, and what "wired" means

By default, finish the claim. Reachability alone does not finish it:

- **The entry point must produce the claimed effect.** `modelRoute` and `modelBudget` (`kervan-core/src/ipc/router.rs:294-297`) were reachable IPC methods with `ts-ipc` parity for months while the router shipped `rules: Vec::new()` and answered the same hardcoded default, and the budget meter stayed at zero — reachable, not wired. A handler that returns constants is a claim with a receipt.
- **A test must fail when the wire is cut.** If deleting the call site leaves the suite green, the call site was decoration, and a tested _parser_ is not a tested wire. #648's port is the positive case: `kervan-core/tests/permission_path_deny_tests.rs` drives `execute_tool_with_permission`, and neutering `permissions/manager.rs:418` fails two of its tests. #658 is the negative case on both halves — swapping `ModelRouter::from_config()` for `ModelRouter::new()` in `ipc/handlers/model.rs:34` leaves all 2247 lib tests green (#683), and the budget recorder has no test at all (#682). Citing #648 rather than #658 is the rule applying to its own examples.
- **Not wired:** a `#[cfg(test)]` caller, a call from another function that is itself dead, an `#[allow(dead_code)]` attribute, a constructor nobody invokes.

Real entry points: an IPC method in `ClientMethod` with its `ts-ipc` protocol entry, a tool path, a startup hook, a config loader reading the documented file (`#658`'s actual wiring — `ModelRouter::from_config_in`). A doc-only lie with no code behind it is also arm 5's business: the fix is to make the doc true, either by building the capability or by moving to arm 4.

## Recording the decision

One decision per claim — a PR with two claims records two — in the commit message, with the evidence it rests on:

- the arm you applied, and one line of why the earlier arms do not hold;
- a **code-side** grep — `kervan-core/src/`, `ts-ipc/`, `gateways/` — proving whether anything serves the claim. Grepping for the "reserved" wording only finds the claim talking about itself and proves nothing.

The commit message is the durable record: it survives the squash merge, unlike a PR description or a session transcript.

## Not a licence

- Not a licence to keep a second engine because part of it is "load-bearing" — arm 3 ports the fraction and deletes the rest, in the same PR, or it does not apply.
- Not a licence to add a "reserved" note and keep code forever — arm 2 requires the reservation to predate the PR, the item to be compiler-reachable, and removal to break persisted configuration.
- Not a licence to wire speculative code into an artificial consumer to dodge a deletion — arm 1 covers the case with no claim, and arm 4 covers the case with a false one.

Previous: [Function-length policy (the ratchet)](function-length.md) | [Index](./README.md) | Next: [Important Files](../reference/important-files.md)
