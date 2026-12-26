# Other hosts

The daemon also shows the sessions of every host in the server's `hosts.list` (`rex hosts add`),
named `label @ host`. `rextile new --host` and the menu create sessions on a host; new tabs go
to their session's host. A session whose blocks the server runs on one host (`rex new --host`)
is named with that host too, and its new tabs and splits run there. Endpoints take `rex -S` forms: a socket path, `https://`, `wss://` or a bare
`host[:port]` for TLS (a tailnet address), `http://` or `ws://` for plain TCP, `ssh://` for
[SSH](#ssh). When Rex or a host
goes away, its windows stay, titled `[disconnected]` and faded in `rextile-term`, and come back with
it; what is typed meanwhile is dropped. When the network fails, that shows after 6 to 8 seconds.

## SSH

```sh
rex hosts add studio ssh://alice@studio:2222
```

This runs your own `ssh`, so `ssh_config` aliases, keys and the agent apply. It can't ask you
anything: `ssh studio` must log in without a password, passphrase or host key prompt. `rex` must be
on the `PATH` of commands run over SSH there, and its server running (`rex server install
ssh://studio` sets both up). Panes share one login.

## `rex open`

A pane answers `rex open` (and `$BROWSER`) itself, opening with `xdg-open` on this machine. From
another host's pane it forwards a `localhost` link's port here first (another port if that one's
taken; the forward lasts until the daemon stops), forwards a sign-in's return port until the
program stops listening on it, and copies a file to a new folder in `/tmp` before opening the
copy. Other hosts can open only `http`, `https` and `mailto` links.

In a tab you haven't shown yet, the daemon answers. It can't if you run `rex -S … open`, since Rex
then doesn't say which pane asked, or if the Rex app is connected too, since Rex can't choose
between them.
