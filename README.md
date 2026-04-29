# cursor-deepseek

DeepSeek proxy for Cursor IDE. Starts a local proxy with instant ngrok tunneling so you can use DeepSeek in Cursor from anywhere.

## Prerequisites

- [Rust](https://rustup.rs) (1.75+)
- [ngrok CLI](https://ngrok.com/download) installed and in PATH
- A free [ngrok](https://ngrok.com) account

## Install

```bash
git clone https://github.com/danilofalcao/cursor-deepseek
cd cursor-deepseek
cargo build --release
cp target/release/cursor-deepseek /usr/local/bin/
```

Or via cargo:

```bash
cargo install --git https://github.com/danilofalcao/cursor-deepseek
```

## Quick start

```bash
cursor-deepseek
```

On first run, you'll be prompted for your ngrok authtoken (get one free at [dashboard.ngrok.com](https://dashboard.ngrok.com)). It's saved to `~/.config/cursor-deepseek/config.json` and never asked again.

Output:

```
  cursor-deepseek v0.1.0
  ============================
  DeepSeek endpoint: https://api.deepseek.com
  Public URL:         https://abc123.ngrok.app
  (local:             http://0.0.0.0:9000)
```

Take the **Public URL** and configure Cursor with it.

### Configure Cursor

1. Open Cursor settings → Models → OpenAI API Key
2. Set **Override OpenAI Base URL** to `https://abc123.ngrok.app/v1` (use your Public URL)
3. Enter your **DeepSeek API key** in the API key field
4. Add custom model names: `deepseek-v4-pro`, `deepseek-v4-flash`

## Usage

```
cursor-deepseek [OPTIONS]

Options:
  -p, --port <PORT>             Server port [default: 9000]
      --endpoint <URL>          DeepSeek API base URL [default: https://api.deepseek.com]
      --ngrok-token <TOKEN>     Ngrok authtoken (overrides env and config file)
      --ngrok-domain <DOMAIN>   Custom ngrok domain (e.g. my-app.ngrok.app)
      --reconfigure             Re-run the interactive configuration wizard
```

### Custom domain (paid plans only)

```bash
cursor-deepseek --ngrok-domain my-app.ngrok.app
```

### Token priority

If `--ngrok-token` isn't passed, the token is resolved from:

1. `NGROK_AUTHTOKEN` environment variable
2. `~/.config/cursor-deepseek/config.json`
3. Interactive prompt (saved for next time)

No API key or model name is needed at startup — both come from Cursor's request at runtime.

## How it works

```
Cursor IDE                       cursor-deepseek                  DeepSeek API
    │                                  │                              │
    │  POST /v1/chat/completions       │                              │
    │  Authorization: Bearer sk-...    │                              │
    │  {"model":"deepseek-v4-pro",     │                              │
    │   "messages":[...]}              │                              │
    │ ───────────────────────────────> │                              │
    │                                  │  Extract key + model         │
    │                                  │  Convert messages            │
    │                                  │  POST /chat/completions      │
    │                                  │ ───────────────────────────> │
    │                                  │                              │
    │                                  │  SSE stream / JSON response  │
    │                                  │ <─────────────────────────── │
    │  Stream forwarded as-is          │                              │
    │ <─────────────────────────────── │                              │
```

The proxy performs these message conversions (required because DeepSeek doesn't support all OpenAI message formats):

- **Array content → string** — multimodal content arrays are flattened to text
- **`role: "function"` → `"tool"`** — renamed for DeepSeek compatibility
- **`tool_calls[].type`** — defaults to `"function"` if missing
- **Tool choice** — specific function tool choices fall back to `"auto"`
- **Functions → Tools** — legacy `functions` field converted to `tools`

## Configuration file

Stored at `~/.config/cursor-deepseek/config.json`:

```json
{
  "ngrok_auth_token": "2abc...",
  "ngrok_domain": "my-app.ngrok.app"
}
```

Run `cursor-deepseek --reconfigure` to update it.

## Environment variables

| Variable | Purpose |
|---|---|
| `NGROK_AUTHTOKEN` | Ngrok authtoken (fallback) |

## License

GPL-2.0
