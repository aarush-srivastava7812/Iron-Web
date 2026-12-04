# Iron Web 1.0

Iron Web Core runs as one Rust process in an Ubuntu CUDA container. SQLite,
FTS5 and exact vector search run in-process. The application image includes
the pinned BGE-small model and runs offline. The workspace graph design is
described in [Workspace memory](workspace_memory.md).

## Run the Core container

Use Docker Desktop's WSL2 backend with NVIDIA GPU passthrough. Run from this
folder. The build runs the Rust test suite and requires network access to fetch
dependencies and model assets. The runtime has networking disabled and no
published ports. Compose assigns one NVIDIA GPU and two CPUs' worth of time.
Builds run with two Cargo jobs.

```powershell
docker compose config --services
docker compose build iron-web
docker compose run --rm --entrypoint nvidia-smi iron-web
docker compose run --rm iron-web check
docker compose run --rm iron-web remember design preference "Use concise Markdown summaries for release-notes-v2.md." example-1
docker compose run --rm iron-web search design "release-notes-v2.md"
docker compose run --rm iron-web search design "How should I summarize a rollout?"
docker compose run --rm iron-web search other-workspace "release-notes-v2.md"
```

`config --services` should list `iron-web`. Each command starts a temporary
container that exits after the operation. The named volume persists at
`/data/memory.sqlite`. Run tests with a separate Compose project name such as
`-p ironweb-core-check` to isolate their data. To run an explicit CPU diagnostic
with the same image on this GPU host, use
`docker compose run --rm -e IRON_DEVICE=cpu iron-web check`.

## How Core stores and searches memory

- `remember WORKSPACE KIND "TEXT" [EVENT_ID]` stores original source text,
  kind, scope and a Unix recording timestamp. The optional event ID makes
  retries with identical data idempotent within that workspace. Reusing
  the ID with different content reports an error.
- Longer text is split into token-sized passages with byte ranges pointing
  back to the original. The encoder produces 384-dimensional unit vectors
  in small batches. A profile derived from the model and tokenizer bytes
  gates vector compatibility. Source, passages, vectors and FTS updates
  commit together in SQLite.
- `search-hybrid WORKSPACE "QUERY"` merges up to 100 source candidates from exact
  cosine and up to 100 from FTS5/BM25 by reciprocal rank fusion. Exact
  artifact-name matches get priority. Output columns are source ID, fused
  score, kind and matched passage. Up to 20 source records are returned.
  `search-vector` prints cosine scores for the vector-only baseline.
- `source WORKSPACE ID` returns the full original text and recording
  timestamp in the same scope. The workspace argument is a local CLI scope
  filter. Wayfinder identity and authorization belong to its future Gateway.
- The legacy schema migrates automatically on first database open. Legacy
  source IDs, scopes, kinds and text survive. Old vector rows lack model
  fingerprints, so legacy records remain searchable through FTS5 immediately.
  Run `docker compose run --rm iron-web reindex WORKSPACE` to rebuild their
  vectors and passages for the current model. Reindexing replaces passages
  transactionally per source. Back up an existing volume before migration.

The CLI keeps one embedding session for each command. It batches text passages
within a command. Measure cold startup separately from warm inference.
Live Wayfinder delivery and workspace integration are
subsequent milestones. See the [final design](iron_web_final_design.txt)
and [Docker implementation plan](docker_implementation_plan.txt).

## Claims and graph retrieval

Use `claim WORKSPACE KIND SUBJECT FIELD VALUE [EFFECTIVE_UNIX]` for an
explicit versioned claim. Supported claim kinds are `preference`, `fact`,
`instruction`, and `rule`. The CLI writes a structured source statement
and returns a claim ID, which is also its source ID.

```powershell
docker compose run --rm iron-web claim design preference User update-format "Brief Markdown" 100
# Use the first command's returned ID in place of CLAIM_ID.
docker compose run --rm iron-web correct design CLAIM_ID "Detailed plain text" 200
docker compose run --rm iron-web recall design User update-format
docker compose run --rm iron-web recall design User update-format 150
docker compose run --rm iron-web history design User update-format
```

The example timestamps make it easy to test as-of recall. Omit a timestamp
to use the current time. Claim output is tab-separated: ID, kind, subject,
field, value, recorded time, valid-from, valid-until, closure recording time,
and predecessor ID. Missing values appear as a dash. Effective intervals
include their start and exclude their end. The CLI rejects future effective
dates. Each field can have one open version within a workspace. Corrections
and `retract WORKSPACE CLAIM_ID [EFFECTIVE_UNIX]` close that version in SQLite.
History remains available. A correction also writes the replacement and its
predecessor link atomically. As-of recall uses the effective timeline.

`remember` still stores raw evidence. Use the typed commands when the
engine needs to resolve a current preference. `mention WORKSPACE SOURCE_ID
"ENTITY"` explicitly links a source to a local entity. A claim also links to
its subject. `search` now combines hybrid search with bounded expansion via
one shared entity, plus a small read-time fuzzy boost for eligible facts and
preferences. Claims outside their validity interval leave ordinary search
and remain accessible through `history`, as-of `recall`, and scoped
`source`. Use `search-explain` for graph paths and fuzzy scores, and
`search-hybrid` for the lexical/vector baseline.

The fuzzy score uses the original Sugeno model with one explicit source and
decays from the recording time. The initial half-lives are 90 days for
preferences and 30 for facts. Rules and instructions skip the decay boost.
Candidate thresholds and context caching belong to the upcoming delivery layer.

SQLite schema version 2 added claim and mention tables. Version 3 adds saved paths and context receipts while preserving
existing source records. The Rust library implements ingestion, graph
traversal, lifecycle and ranking. CUDA runs embedding inference in the same
container. Tokenization, joins and ranking use the CPU.

## Two-hop evidence, context and evaluation

- `edge WORKSPACE SOURCE_ID FROM RELATION TO` records a directed relationship
  with a source. `save-path WORKSPACE EDGE_ID EDGE_ID` saves an adjacent
  two-edge path. `path WORKSPACE PATH_ID` resolves its source IDs and checks
  that both sources are currently eligible.
- `context WORKSPACE RUN AGENT TOKEN_BUDGET "QUERY" [PATH_ID ...]` prepares a
  scoped context packet. An explicitly selected path enters context only if
  both sources fit the budget. The budget counts the returned context string
  with the local tokenizer. The host must account for its own prompt template.
- `ack-context WORKSPACE PACKET_ID AGENT` records a trusted caller's
  acknowledgement. A changed database revision rejects a first acknowledgement
  as stale. The standalone CLI uses the supplied scope. A real Wayfinder
  integration must authorize the caller and bind packet use at delivery.
- `revoke-source WORKSPACE SOURCE_ID` consumes a source revocation by removing
  its stored text, passages, lexical and vector entries, and mentions. It
  closes linked claims and makes dependent saved paths ineligible. Existing
  diagnostic receipts keep IDs and timing metadata. The host manages retention,
  backups and previously exported files.
- `snapshot WORKSPACE` emits local replay JSON with scope, claim validity,
  context lineage, status, token usage, and elapsed time. It excludes query
  text, claim values, and source text. Open [inspector.html](inspector.html) and
  load a scoped export. The replay shows observed packet timings and receipt
  status. Detailed agent handoff and per-stage spans require runtime telemetry.

```powershell
docker compose run --rm -T iron-web snapshot design > snapshot.json
Get-Content .\cases.jsonl | docker compose run --rm -T iron-web evaluate > retrieval-report.json
```

Each evaluation line has the following shape. Ingest the source corpus first
and map gold evidence to the source IDs assigned by Iron Web.

```json
{"id":"case-1","workspace":"design","query":"How should I summarize a rollout?","gold_source_ids":[1]}
```

The Rust runner compares vector, hybrid, and one-hop graph retrieval with the
same query embeddings and eligible records. It reports Recall@5, MRR@5,
embedding time and per-mode retrieval time. It expects current-state references
and checks that gold source IDs are visible in scope. Official dataset adapters
and answer scoring will depend on the supplied data and protocols.

## LoCoMo retrieval benchmark

The LoCoMo adapter uses the upstream `data/locomo10.json` release. It builds
an in-memory test database, keeps all sessions in each included conversation,
and selects nested samples of 5%, 10%, and 20% of the questions, rounded to the
nearest question. A deterministic hash orders questions within each
conversation and category. The adapter interleaves those groups proportionally.
Each session is one source. Gold turn IDs are mapped back to session IDs.
Adversarial questions and questions with missing or unmapped evidence are
counted separately and excluded from evidence retrieval metrics.

The graph variant links sessions through shared, comparatively rare dialogue
terms. Questions, answers, and annotated evidence do not populate the index.
The report includes session-level Recall@5, Hit@5, MRR@5, retrieval timing,
sample IDs, and per-case results. These scores evaluate evidence retrieval.

With `locomo10.json` under `benchmark-data/`, run from this folder:

```powershell
docker compose -p ironweb-locomo build iron-web
$inputDir = (Resolve-Path benchmark-data).Path
docker compose -p ironweb-locomo run --rm -T -v "${inputDir}:/benchmarks:ro" iron-web locomo /benchmarks/locomo10.json > benchmark-data/locomo-results.json
```

Dataset source and license: https://github.com/snap-research/locomo

Graph reranking preserves the first four hybrid results. It expands through
entities whose normalized labels match a phrase in the query and ranks the
bounded neighbor pool by query-term overlap and existing hybrid relevance.
Graph and fuzzy scores can affect the remaining slot. Saved typed two-hop
paths are evaluated separately through the context command.

Saved two-hop paths are selected automatically in graph search and context
when the query names both endpoint entities and both sources remain eligible.
An explicit path ID on the context command overrides automatic selection.
LoCoMo has shared-term links but no saved typed paths. Its report therefore
measures fallback graph behavior. Evaluation outputs Recall@5 and Recall@20.
