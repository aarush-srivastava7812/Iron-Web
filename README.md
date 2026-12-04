# Iron Web

Start with [Iron Web 1.0](Iron%20Web%201.0/README.md), the local Rust memory engine. The Ubuntu Docker service uses CUDA for embeddings and returns up to 20 scoped evidence records by default. See the [retrieval results](Iron%20Web%201.0/BENCHMARKS.md) and [workspace memory design](Iron%20Web%201.0/workspace_memory.md).

## Earlier Python memory engine


Iron Web stores and retrieves text and structured claims across sessions. It uses embedded Qdrant for semantic search and FalkorDB for relationships, validity intervals, and claim history. The shared service adds authenticated user spaces, durable event receipts, context assembly, and evidence-linked work coordination.

## Run the local memory UI

From the repository root, use Python 3.12 and Docker Desktop or an existing FalkorDB service.

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r requirements.txt
docker compose up -d --wait falkordb
.\.venv\Scripts\python.exe server.py
```

Open http://127.0.0.1:8080/. Use `memory.MemoryEngine` or `memory.tool_adapter.MemoryToolAdapter` to call the memory engine directly from Python.

The default FalkorDB endpoint is `127.0.0.1:6379`, with graph `iron_web` and Compose volume `iron_web_falkordb_data`. Configure connections in `config.yaml` or with `FALKORDB_HOST`, `FALKORDB_PORT`, `FALKORDB_GRAPH_NAME`, and `FALKORDB_TLS`. Set credentials through `FALKORDB_USERNAME` and `FALKORDB_PASSWORD`.

Embeddings initialize on demand and may download model files. The default extraction policy, `none`, stores text without extracting entities. Optional hosted extraction uses `requirements/nim.txt`, `extraction_policy: nim`, and `NVIDIA_API_KEY`. Install the CPU and GPU dependency profiles in separate environments.

## Run the authenticated shared service

With FalkorDB running, create a local runtime and start the shared API.

```powershell
.\.venv\Scripts\python.exe scripts/setup_shared_service.py --runtime data/shared_service
.\.venv\Scripts\python.exe shared_server.py --config data/shared_service/service.json
```

Open http://127.0.0.1:3351/ or use `memory.shared.client.SharedMemoryClient`. The setup command writes local credentials under `data/shared_service/`. See the [shared service guide](docs/shared_memory_service.md) for receipt handling, structured claims, and backup and restore.

## Verify and evaluate

```powershell
.\.venv\Scripts\python.exe -m pip install -r requirements/dev.txt -r requirements/nim.txt
.\.venv\Scripts\python.exe -m pytest
.\.venv\Scripts\python.exe scripts/diagnose.py
```

Ordinary tests use offline model fixtures and isolated databases. Integration tests need FalkorDB. The [dataset guide](datasets/README.md) explains how to obtain inputs for local retrieval evaluations with `scripts/evaluate.py` and `scripts/export_slice.py`.

See the [memory documentation](docs/index.md) for architecture, claim lifecycles, three-tier context, and the optional Kùzu importer.
