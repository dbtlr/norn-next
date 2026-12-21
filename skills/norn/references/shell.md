# CLI help

Use `norn -h` for a short overview and `norn <command> --help` for constraints and examples. Help never reads a vault. A bare `norn` shows root help. Global flags can precede or follow the command. Use `--vault NAME` only where help lists it. Set a deadline with `--timeout 30s`. Attach option-like values with `=` and put option-like paths after `--`. Read the build identity without starting a host.

```sh
norn --version --format json
```

## Generate `completions` and `manpage`

Choose the relevant shell and create its destination directory first. Redirection overwrites an existing file. Regenerate after updating Norn.

```sh
norn completions bash > ~/.local/share/bash-completion/completions/norn
norn completions zsh > ~/.zfunc/_norn
norn completions fish > ~/.config/fish/completions/norn.fish
norn manpage > ~/.local/share/man/man1/norn.1
```

Zsh needs `~/.zfunc` on `fpath` before `compinit`. If the page is missing, check `MANPATH` for `~/.local/share/man`.
