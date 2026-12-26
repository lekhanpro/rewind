# Network for commands, host by host

Commands of the agent have no network. When one needs something from the internet, the agent names the hosts, and you are asked for each:

```
Let this command reach registry.npmjs.org?
  1  Yes
  2  Yes, until I quit: commands may reach registry.npmjs.org
  3  No
```

For hosts that need no question, put them in `~/.config/rewind/config.toml`. A project cannot set this.

```toml
allow_hosts = ["registry.npmjs.org", "static.crates.io", "*.pythonhosted.org", "git.example.com:8443"]
```

- A name means that host alone. `*.` in front means everything below the name, and not the name itself.
- Without a port, 80 and 443 are meant.
- Only names on the internet can be given, no addresses.

They count for commands of the agent, for your own `!` lines and for checks, not for hooks, language servers and programs that keep running. When a command asked for another host, its output says which.

The agent can still ask for the whole network, for one command or until you quit. That is a different question, and what follows does not count for it.

## How it works

The sandbox stays without network. In it there is one door: a proxy for HTTP and HTTPS on 127.0.0.1, which runs outside, in Rewind, and which the command finds in `HTTP_PROXY`, `HTTPS_PROXY` and their small twins. For every connection the proxy

- compares the name and the port with what was agreed to. It does not even look up others,
- looks up the name itself, once, and connects only to addresses it has checked. Those of this machine, of the networks it is in, and of private and special ranges are refused, whatever the name, also when a name leads somewhere else the second time,
- lets one request through for `http://` and tells the server the name that was agreed to. For HTTPS it passes the bytes on.

The door closes when the command ends.

## What it does not do

- **It does not stop data from leaving through a host that you allowed.** Whoever can reach a host can send it something: an upload, a package that is published, a long address. On hosts where anybody can have an account, such as GitHub, a package registry or a file store, that can be somebody else's account.
- **It does not look into HTTPS.** The proxy sees the name that a program asks it for. A server behind that name which also answers for others, as those of large networks do, can be asked for another site inside the encrypted connection. Nor does the proxy know whether it is HTTPS at all that a program speaks to port 443.
- With `*.`, the names themselves can carry something out to whoever runs that domain.
- An address of the internet that leads back to you is not recognised: the public address of your router, or a company network that uses public addresses without this machine being in it.
- Programs of the same run that keep running (`/jobs`) share the network of its commands, so they can use the door while a command has it open.

## When something does not work

- Programs that do not read those variables have no network. Among them are ssh, so also git over ssh, most Java programs unless told with `-Dhttps.proxyHost`, and Node before version 24.
- WebSockets over `http://`, and uploads over `http://` without a `Content-Length`, are refused. Over HTTPS both work.
- The proxy connects directly. Where the internet can only be reached through a proxy of your company, it does not work yet; use the whole network there.
