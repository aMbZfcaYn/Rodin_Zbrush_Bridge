# Protocol Fixtures

Phase 0 stores Rodin browser compatibility fixtures in this directory.

Fixtures must be derived from `docs/websocket-api.md` and verified browser behavior. They must not be copied blindly from a reference plugin or expanded with handlers that the webpage does not call.

Each scenario should preserve exact request and response JSON plus a short provenance note. At minimum, Phase 0 must cover:

- `send_model` connection probe and asset submission;
- `fetch_task` with and without a task;
- `fetch_material_config` with explicit `config.model = "obj"`;
- `fetch_sim_ready` falling through to `default`;
- `ping_client` and strict `ping_client_return.status = "ok"`.

No golden payload is included in the repository scaffold because protocol values must be established as part of Gate P0.

