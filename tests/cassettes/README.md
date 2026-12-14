# Shared SSE cassette fixtures

Provider tests (`T1.A1`, `T1.A2`) and the headless E2E test (`T1.D3`) replay the **same** JSONL
cassette format over a local `tokio::net::TcpListener` mock HTTP server. No network access and no
API keys are used in CI.

Each line is one HTTP turn (one request/response exchange):

```json
{"status":200,"headers":{"content-type":"text/event-stream"},"sse_frames":["event: message_start\ndata: {...}\n\n","event: message_stop\ndata: {...}\n\n"]}
```

* `status` (number, required) — HTTP status code to return.
* `headers` (object of string → string, optional) — extra response headers (e.g. `retry-after`).
* `sse_frames` (array of strings, optional) — raw text frames written in order after the HTTP
  response headers. Concatenating them forms a valid `text/event-stream` body. An error turn can
  have an empty array and a non-2xx `status`.

The mock server consumes turns in file order: HTTP attempt 1 reads line 1, attempt 2 reads line 2,
and so on. A retry test is simply a cassette whose first line is `status: 429` (optionally with
`headers: {"retry-after": "0"}`) and whose second line is a successful SSE turn.

Fixture locations:

* `tests/cassettes/anthropic/*.jsonl` — T1.A1
* `tests/cassettes/openai_compat/*.jsonl` — T1.A2
* `tests/cassettes/e2e/*.jsonl` — T1.D3
