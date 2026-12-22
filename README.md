# Iron Web

Iron Web is a memory layer for multi-agent applications. It keeps versioned requirements with source evidence, assembles scoped context, and checks whether a result is still valid when a requirement changes. Voyara is the travel planner that exercises it. A separate read-only dashboard lets you inspect what agents actually used.

[Watch the 2:58 walkthrough](youtube-upload/ironweb-voyara-2m58-final.mp4) · [Open the Voyara demo](https://voyara-travel-taupe.vercel.app) · [Run the offline check](#verify-the-budget-change) · [Read the engineering guide](docs/engineering-guide.md)

## See a requirement change propagate

The recorded walkthrough changes a trip budget from **INR 200,000 to INR 120,000**. The saved plan becomes stale. When the agents rebuild it, the dashboard shows the revised Budget agent context and its supporting claim.

| Before the change | After the change |
| --- | --- |
| ![Budget agent context with the original INR 200,000 claim](docs/screenshots/demo-2026-10-18/context-budget-before.png) | ![Budget agent context with the revised INR 120,000 claim](docs/screenshots/demo-2026-10-18/context-budget-after.png) |

[Dashboard screenshots](docs/screenshots/demo-2026-10-18/README.md) · [Transcript](youtube-upload/voiceover-transcript-reviewed.txt) · [Hosted setup and limits](deploy/voyara/README.md)

## Who built what

Iron Web was a FalkorDB hackathon collaboration between **Aarush Srivastava** and **Vansh Varshney**.

| Contribution | Commit evidence |
| --- | --- |
| **Aarush led the TinyFish integration.** He connected four public-research specialists to Voyara, kept private trip requirements inside the application, and validated source links and price units before feeding results into planning. He added background jobs that the browser can resume polling after a refresh, active-request deduplication, and a two-slot provider submission limit so local waiting does not spend the provider execution deadline. | [Integration and planner jobs](https://github.com/aarush-srivastava7812/Iron-Web/commit/d43e2ac19) · [Concurrency fix and regression](https://github.com/aarush-srivastava7812/Iron-Web/commit/bc5addad0) |
| **Aarush worked on memory and observability.** He migrated the graph store from Kùzu to FalkorDB, added three-tier context and stale-requirement guards, and connected the travel agents to that runtime. He built the live dashboard and added stalled-stream detection with a browser regression. | [Graph migration](https://github.com/aarush-srivastava7812/Iron-Web/commit/0ee86c9ad) · [Context lifecycle](https://github.com/aarush-srivastava7812/Iron-Web/commit/2a109e9cb) · [Agent integration](https://github.com/aarush-srivastava7812/Iron-Web/commit/695e272d6) · [Dashboard](https://github.com/aarush-srivastava7812/Iron-Web/commit/672195c94) · [Stream recovery](https://github.com/aarush-srivastava7812/Iron-Web/commit/9633f6573) |
| **Vansh contributed the initial travel agent module and regional catalogs.** His commits introduced the orchestrator and specialist scaffolding, then added the Kashmir and Kerala catalogs, illustrated maps, and travel platform fixes. | [Initial agent module](https://github.com/aarush-srivastava7812/Iron-Web/commit/a43b0e08e) · [Regional catalogs](https://github.com/aarush-srivastava7812/Iron-Web/commit/b905b56a0) |

## Verify the budget change

The offline test uses authenticated application requests, a disposable FalkorDB instance, temporary Qdrant and SQLite stores, and deterministic embeddings. It checks that a budget edit invalidates the existing context proof, makes the old draft stale, and produces a current draft with the new budget. No model API credentials are needed.

With Python 3.12 and Docker, install the test dependencies in a virtual environment and start a disposable graph database from the repo root.

```sh
python -m pip install -r requirements.txt -r requirements/nim.txt -r requirements/application.txt -r dashboard/backend/requirements.txt -r requirements/dev.txt
docker run --rm -d --name iron-web-review -p 127.0.0.1:6389:6379 -e BROWSER=0 falkordb/falkordb:v4.20.7
docker exec iron-web-review redis-cli ping
```

Once Redis returns `PONG`, run the acceptance test.

```sh
FALKORDB_PORT=6389 VOYARA_AGENT_MODE=offline python -m pytest -q tests/test_finalisation_acceptance.py::test_budget_change_invalidates_old_context_and_rebuilds_current_plan
```

In PowerShell, set `$env:FALKORDB_PORT = '6389'` and `$env:VOYARA_AGENT_MODE = 'offline'` before running the same Python command. Stop the disposable database with `docker stop iron-web-review` after the check.

[Test source](tests/test_finalisation_acceptance.py) · [GitHub Actions runs](https://github.com/aarush-srivastava7812/Iron-Web/actions/workflows/offline-acceptance.yml) · [Full local setup](docs/engineering-guide.md#local-setup-and-startup)

## What the graph migration measured

Comparing the optimized FalkorDB implementation with the earlier Kùzu implementation, warm hybrid retrieval was faster on all three sampled workloads. Fresh ingestion took longer.

| 20% question cohort | Mean warm hybrid query latency | Fresh ingestion time |
| --- | ---: | ---: |
| DMR | 29.82% lower | 3.19× as long |
| LoCoMo | 24.66% lower | 2.09× as long |
| LongMemEval | 31.40% lower | 14.30× as long |

Returned rankings agreed across backends for these fixed profiles. The dataset runs disabled entity extraction and measured storage and retrieval behavior under the documented workload. The report also includes a separate synthetic graph-expansion experiment and the alternating write/search results. [Methodology, raw results, and limitations](report/full20_graph_analysis_20261013/report.md)

## Architecture and operating limits

- **Memory and context.** Python services manage scoped claims and bounded context. FalkorDB stores graph evidence, embedded Qdrant stores vectors, and SQLite stores receipts. One application process owns the embedded stores.
- **Application and research.** FastAPI and LangGraph coordinate planning. In TinyFish mode, the provider researches public destination information. The application applies private requirements and revalidates the plan against current memory. [TinyFish integration](docs/tinyfish_local.md)
- **Inspection.** A read-only FastAPI relay streams published snapshots to the React dashboard. Recorded contexts can be replayed within a bounded in-memory window. [Dashboard guide](dashboard/README.md)
- **Durability.** The free hosted demo uses ephemeral storage. Cross-store compensation handles caught write failures, with crash-atomicity across graph and vector stores still open. [Architecture](docs/engineering-guide.md#current-architecture) · [Recovery evidence](report/finalisation_20261018/RECOVERY.md)
