# rw-llm

Talks to models: Anthropic messages, OpenAI responses and chat completions, which also covers OpenRouter, Gemini, DeepSeek, Groq, Ollama, vLLM and llama.cpp.

## Try everything without a key

`rw_llm::fake` is a server that streams like the real ones, in all three formats. It needs no network and costs nothing.

```sh
cargo run -p rw-llm --example fake            # the demo model on port 8123; --help lists the options
OPENAI_BASE_URL=http://127.0.0.1:8123/v1 rewind --model local/demo
ANTHROPIC_BASE_URL=http://127.0.0.1:8123 ANTHROPIC_API_KEY=any rewind --model anthropic/claude-demo
```

Run the client in the folder that `rewind demo` makes and ask it to "fix the failing tests". For the responses format, set `[provider]` in the config file with `kind = "responses"` and `base_url = "http://127.0.0.1:8123/v1"`, and `model = "claude-demo"` above it: with `[provider]`, the name goes to the server as it is, without `local/`, and variables such as `OPENAI_BASE_URL` do not count.

What can go wrong with the requests, counted from 1:

| Option | What happens |
| - | - |
| `--fault 3=429:20` | rate limit, with 20 seconds to wait |
| `--fault 4=cut:100` | the connection breaks after 100 letters |
| `--fault 5=529` | an error with that status |
| `--fault 6=stall` | silence after a good start |
| `--fault 7=slow:5` | the first word takes 5 seconds |
| `--calls hermes` | tool calls arrive as text; also `qwen`, `llama`, `deepseek` |
| `--ollama 4096` | behaves like Ollama with that much context |

`--session FILE` replays the `steps.jsonl` of a real session or a JSON list of turns, and `--pace 0` does so without waiting. The server refuses what real ones refuse, such as a call without a result. All lanes of a race get the same answers, since nothing in a request tells them apart.

In tests, use `Fake::start` with any `Provider`; `seen()` returns what was sent. `tests/sessions.rs` has examples.

## What to know when using it

- `Delta::Wait` comes before every wait. `Provider::hurry` ends it. `Timing::longest_wait`, 6 hours by default, is the most one reply waits for a limit whose end is known. Pass another `Timing` to `Server::with_timing`.
- If a reply breaks off after text was sent, Claude is asked to go on, as Anthropic's docs describe. Elsewhere the error is an `Interrupted`, which holds the text that had arrived and says whether asking again is worth it. The engine then does.
- Silence for 20 seconds in the middle of an answer is told with a `Delta::Wait` as well. After two minutes the connection is given up.
- `Message::Files`: a file the user has just attached goes through or is an error. Older ones, and those from tools, become a note when the model or server cannot take them, so a session never gets stuck on a picture.
- `Server::inspect` returns the size, price and abilities of the model, and warnings for the user, such as too little context in Ollama. `model_info` knows the same afterwards, without asking.
- `keys` keeps API keys: environment first, then the desktop's key store, else a file with mode 0600.
