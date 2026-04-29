# Technical Architecture

## Project Overview

**cursor-deepseek** is a local HTTP proxy that bridges the Cursor IDE (which speaks the OpenAI-compatible API) with DeepSeek's AI API. It transparently handles format incompatibilities between the two — message role naming, content shapes, tool call schemas, and legacy function definitions — so Cursor can use DeepSeek models (`deepseek-v4-pro`, `deepseek-v4-flash`) with zero client-side changes. An ngrok tunnel is automatically provisioned to expose the proxy publicly.

## Architecture

```
                               Cursor IDE
                                   |
                           POST /v1/chat/completions
                           Authorization: Bearer <key>
                                   |
                                   v
                          ┌──────────────────┐
                          │   ngrok tunnel    │   https://xxx.ngrok.app
                          │ (public ingress)  │
                          └────────┬─────────┘
                                   |
                          ┌────────┴─────────┐
                          │  main.rs          │
                          │  ┌─────────────┐  │
                          │  │ spawn_ngrok │  │
                          │  │ wait_for_url│  │
                          │  └──────┬──────┘  │
                          │         │ Arc<    │
                          │         │ AppState│
                          │         v         │
                          │  Axum Router      │
                          │  .fallback(       │
                          │   proxy_handler)  │
                          └────────┬─────────┘
                                   |
                          ┌────────┴─────────┐
                          │  handler.rs       │
                          │  ┌─────────────┐  │
                          │  │ Auth extract │  │
                          │  │ JSON parse   │  │
                          │  │ no_thinking  │  │
                          │  │ inject       │  │
                          │  │ convert      │──┤── convert.rs
                          │  │ messages()   │  │
                          │  │ functions→   │  │
                          │  │ tools        │  │
                          │  │ tool_choice  │  │
                          │  │ normalize    │  │
                          │  │ upstream req │  │
                          │  └──────┬──────┘  │
                          └────────┬─────────┘
                                   |
                          ┌────────┴─────────┐
                          │  DeepSeek API     │
                          │  /chat/completions│
                          └──────────────────┘
```

**Data flow:**

1. Cursor sends an OpenAI-compatible chat completion request to the ngrok public URL.
2. The Axum server's single catch-all fallback routes it to `proxy_handler`.
3. `proxy_handler` extracts the `Authorization: Bearer <key>` header and reads the JSON body.
4. The request passes through a conversion pipeline (content flattening, role renaming, tool choice normalization, function-to-tool migration).
5. If `--no-thinking` is set, the `thinking` field is injected and `reasoning_effort` is removed.
6. The transformed request is forwarded to DeepSeek's API over HTTP/2.
7. For streaming requests (`stream: true`), the SSE byte stream is relayed directly. For non-streaming, the JSON response is forwarded as-is.
8. Error responses from DeepSeek (4xx/5xx) are preserved with original status codes and bodies.

## Component Map

| Module | Responsibility |
|---|---|
| `main.rs` | CLI entry point; parses flags via clap; spawns ngrok as a child process; polls the ngrok agent API (`127.0.0.1:4040/api`) every 250ms until a public HTTPS URL is available (15s timeout); starts the Axum server; handles graceful shutdown (Ctrl+C / SIGINT) and cleans up the ngrok child. |
| `config.rs` | Defines the `Cli` struct with clap derive macros. Flags: `--port` (default `9000`), `--endpoint` (default `https://api.deepseek.com`), `--verbose`, `--no-thinking`. |
| `handler.rs` | HTTP request handling. Routes via method+path inspection inside a single `.fallback()` handler. `handle_models()` returns a hardcoded model list. `handle_chat_completions()` orchestrates the full pipeline: auth extraction, body parsing, conversion, upstream forwarding, and streaming/non-streaming response relay. CORS is handled manually (no middleware). |
| `convert.rs` | All message format transformations required for DeepSeek compatibility. See Conversion Pipeline below. |
| `types.rs` | Core data structures: `Message`, `ToolCall`, `FunctionCall`, `Tool`, `Function`. Also holds the `AppState` struct injected into request handlers. |

## Key Design Decisions

- **No API key storage.** The proxy never stores the DeepSeek API key. Cursor passes it as `Authorization: Bearer <key>` on every request, and the proxy forwards it verbatim. This follows a security-conscious design where credentials live only in the client's memory.

- **Single catch-all router.** Instead of registering individual routes, every request hits `.fallback(handler::proxy_handler)` which internally dispatches by HTTP method and path. This centralizes CORS handling, error formatting, and routing logic in one place.

- **HTTP/2 prior knowledge.** The upstream `reqwest` client is built with `.http2_prior_knowledge()` to skip the HTTP/1.1 upgrade dance. This improves performance, especially for long-lived streaming connections.

- **ngrok tunnel.** A public HTTPS tunnel is automatically created by spawning `ngrok http 127.0.0.1:<port>` as a child process. The proxy polls ngrok's local agent API to discover the public URL. This eliminates the need for the user to set up port forwarding, reverse proxies, or public DNS.

- **`--no-thinking` flag.** DeepSeek's "thinking" (reasoning) mode can significantly increase token usage and latency. This flag globally disables it by injecting `{"thinking": {"type": "disabled"}}` in the request body and stripping the `reasoning_effort` field if present.

- **Legacy `functions` support.** The OpenAI ecosystem has transitioned from top-level `functions` arrays to the newer `tools` format. This proxy accepts both, converting `functions` to `tools` under the hood so DeepSeek can process them regardless of what the client sends.

- **Graceful shutdown.** On Ctrl+C, the server logs the tunnel URL being closed and kills the ngrok child process, ensuring no orphan processes are left running.

## Conversion Pipeline

Every chat completion request passes through these transformations in order:

1. **Content flattening** (`get_content_string`) -- Multimodal content arrays (text + image parts) sent by Cursor are flattened to a plain string. Only items with `type == "text"` are kept; their `text` fields are concatenated. JSON objects are serialized. `null` content becomes an empty string.

2. **Tool call type defaulting** -- Any tool call whose `type` field is `null` is set to `"function"`. DeepSeek requires this field to be present.

3. **Reasoning content init** -- For assistant messages that contain tool calls but lack a `reasoning_content` field, the field is initialized to an empty string. DeepSeek requires this field on assistant tool-call messages.

4. **Role renaming** -- Messages with role `"function"` (OpenAI's legacy tool response role) are renamed to `"tool"` (DeepSeek's expected role).

5. **Functions-to-tools migration** -- If the request has a top-level `functions` array, each function definition is wrapped in a `Tool` with `type: "function"` and injected as `tools`. The original `functions` field is removed.

6. **Tool choice normalization** (`convert_tool_choice`) -- DeepSeek does not support per-function `tool_choice` (e.g., `{"type": "function", "function": {"name": "foo"}}`). Object-shaped tool choices are replaced with `"auto"`. String values `"auto"`, `"none"`, and `"required"` are passed through. Unknown strings also fall back to `"auto"`.

## API Surface

All requests flow through the single catch-all fallback handler. Supported paths:

| Method | Path(s) | Purpose |
|---|---|---|
| `OPTIONS` | Any | CORS preflight response |
| `GET` | `/v1/models`, `/models` | Returns hardcoded model list (`deepseek-v4-pro`, `deepseek-v4-flash`) |
| `POST` | `/v1/chat/completions`, `/chat/completions`, `/v1/chat`, `/chat` | Main proxy endpoint — transforms and forwards to DeepSeek |
| Any other | Any other | `404` JSON error |

## Runtime Dependencies

### Rust crates

| Crate | Purpose |
|---|---|
| `axum` 0.7 | Web framework (routing, extractors, response builders) |
| `tokio` 1 | Async runtime (full features) |
| `reqwest` 0.12 | HTTP client with HTTP/2, brotli/gzip, streaming |
| `serde` / `serde_json` 1 | JSON serialization/deserialization |
| `clap` 4 | CLI argument parsing |
| `tracing` / `tracing-subscriber` 0.1/0.3 | Structured logging with `RUST_LOG` filter support |
| `bytes` 1 | Efficient byte buffers for SSE streaming |
| `futures` 0.3 | Stream utilities (StreamExt) |
| `anyhow` 1 | Flexible error handling |
| `tower-http` 0.5 | CORS middleware (available but not used — CORS is handled manually) |

### External

- **ngrok CLI** -- Required at runtime for automatic public HTTPS tunnel creation. Must be installed and in PATH, with a valid auth token configured via `NGROK_AUTHTOKEN` environment variable or ngrok config file.
