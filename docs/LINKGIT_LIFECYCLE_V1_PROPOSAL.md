# LinkGit Lifecycle V1 Pure Proposal

Status: branch-only, pure, and default OFF. No storage, Git server, API, payment, live state, or pruning path is connected.

The proposal defines domain-separated SHA-256 commitments for Git object kind, length, and bytes; canonical ref/snapshot roots; deterministic graph reachability; explicit authorization and fast-forward/force-policy inputs; orphan TTL and bounded retention; replay-safe prune challenges; private-repository key-version access facts; and mirror-write outcomes with reconciliation plans.

Private grant revocation means no future key-version access. It cannot make a recipient forget plaintext or keys already obtained; the fact is named `RevokedFutureAccessPastPlaintextUnrecoverable` to prevent a false confidentiality claim.

Primary and mirror writes are not simultaneous and cannot be made atomic by these primitives. The outcome is always one of both, primary-only, mirror-only, or neither, followed by an explicit reconciliation plan. A mirror-only recovery requires verification before copying to primary.

Before runtime work, Shin/gate must decide canonical object compatibility with native Git IDs, ref-policy authority, force-push policy, graph proof/storage limits, orphan TTL, prune challenge window and incentives, retention authority/cost, key distribution/rotation, primary source of truth, reconciliation retry/idempotency, and crash/restart behavior. Adversary tests must add cyclic/huge graphs, malicious ancestry, ref-name edge cases, concurrent updates, prune-vs-retain races, mirror divergence, old-key ciphertext, and mixed-version replay.

Needs Shin + coordinated gate; not shipped.
