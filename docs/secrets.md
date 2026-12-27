# Secrets in files and output

What the agent reads goes to the company that runs the model. Before it does, Rewind replaces values that look like secrets with placeholders:

```
DB_PASSWORD=HIDDEN_password_3f9a1c2e7b04
```

The model can work with that word as with any other. When it writes or edits a file, searches for it or runs a command, the real value takes its place, with the right quotes in a command. So your files hold real values and never placeholders. You see the files as they are, and a short notice when something was hidden.

`hide_secrets = false` in the config turns this off.

## What is found

- Keys in formats that are known: Anthropic, OpenAI, OpenRouter, AWS, GitHub, GitLab, Slack, Stripe, Google, Groq, xAI, Hugging Face, npm, PyPI, Tavily, SendGrid, DigitalOcean, Linear, Shopify, Databricks and age.
- Private keys, line by line, also when only a part of the file was read.
- Long random values beside a name that ends in `password`, `_PASS`, `secret`, `token`, `api_key`, `SECRET_KEY`, `SERVICE_ROLE_KEY` and the like, in any language, and after `Bearer` and `Basic`.
- Shorter passwords beside such a name in capitals, as in `.env` files, commands and `compose.yml`, also in the output of `grep`. Code beside such a name, as in `DB_PASSWORD: z.string().min(1),`, is no password.
- Passwords in addresses: `postgres://app:password@host`.

Hashes, ids and lock files are left alone, and so are values that only stand in for something, such as `changeme` or `${PASSWORD}`.

## What is not

- A password that people can say, beside a name in small letters: `password: hunter2` in YAML, INI or code. Many tests are full of them.
- A password of letters only, such as `ADMIN_PASSWORD=correcthorsebattery`, or one with spaces in it.
- A key in a format that is not in the list, without a telling name. The same goes for a line of a private key that turns up alone, before the rest was seen.
- A secret in another form, such as in Base64 or with `%40` for `@`, or taken apart by a command.
- Pictures, and PDFs that are sent as they are.
- Names of files, and other private things: addresses, names, customer data.
- [Guests](teams.md#guests). Claude Code and the others read the files by themselves.
- What a command or an MCP server sends away on its own.

## Good to know

- `fetch`, `web_search`, `remember` and the tools of MCP servers get no hidden values, because they would leave from there. The model is told so and can use a command, for which you are asked when it needs the network. A command that has the network can send away the real value.
- Inside a command for another program that reads signs in its own way, such as `sed` or a second shell, a value with such signs is refused, and the model is told what to do instead. Else a `&` or `$` in a password would quietly change it.
- When a placeholder comes back damaged, or stands for a value of which only a part was read, nothing is done and the model is told why.
- If a random value is recognised only later in a conversation, it is hidden in the older part from then on. It has been sent by then.
- The session on your disk keeps what was read, as it always did. The placeholders are made with a random number, which lies beside it in `steps.jsonl.salt` and says nothing about your secrets.
