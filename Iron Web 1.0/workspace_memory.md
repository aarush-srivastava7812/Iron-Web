# Workspace memory design

The Core memory container and a Wayfinder workspace container each own a
separate SQLite file. Core owns the user's approved shared defaults and
allowed reusable knowledge. Each workspace owns its project facts, local
preferences, tool and skill outcomes, graph edges and search indexes. Both
will use the same Rust memory logic. The present Core CLI runs against its
own volume with networking disabled. This document describes planned
workspace behavior.

## How a workspace uses its graph

1. Wayfinder derives workspace and actor identity from its trusted execution
   context. A memory operation enters that workspace's Rust memory layer
   with this scope. An AI prompt cannot grant a larger scope.
2. Source events retain their original text and provenance. Project entities
   and mentions link back to those sources. Explicit claims carry a kind,
   version, authority, and effective and recorded times. A tool outcome also
   carries the tool or skill version that produced it.
3. The workspace searches its own SQLite lexical and vector indexes. It uses
   bounded one-hop graph reranking and may expand a vetted two-hop path when
   relevant. It rechecks each edge and source before delivering the result.
4. The Gateway can supplement a workspace result with authorized Core
   defaults. An active workspace override applies inside that workspace.
   Enforced Core rules use their own precedence policy. Other workspaces
   never receive this workspace's private graph as a side effect.
5. Promotion is an explicit approved write to Core with stable source and
   revision references. A high ranking score can suggest promotion.
   Turning memory off stops both use and writes for the workspace.

For example, Core can store a general preference for short status updates.
A single research workspace can use the local override “include the test
details.” A correction there changes that workspace's current value and
keeps its history. Authorized promotion can turn the preference into a Core
default through a separate write.

## Ownership and failure behavior

Each container owns its database and its derived indexes. A future
authenticated local Gateway carries only permitted requests or evidence.
Opening Core's live SQLite file from a workspace would bypass that boundary.
If Core is unavailable, the workspace may use authorized local evidence and
mark Core context unavailable. If a source is revoked or forgotten, the
receiving engine must suppress it immediately and purge linked vectors,
graph paths, caches and exports under its control. The data layer owns
retention policy and delivery of these lifecycle events.

The transport, deletion event contract and GPU sharing policy are integration
decisions. Authorized workspace text may be sent to a central local GPU
runner only when the policy permits that transfer. Continue prototyping
against synthetic data until identity, revocation, and scope tests pass.

Before connecting real workspaces, verify workspace isolation, Core fallback
and override ordering, explicit promotion, revocation, and behavior while
Core is unavailable. See the [final design](iron_web_final_design.txt).
