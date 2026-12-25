`with-env.sh FILE COMMAND [ARG...]` runs a command with the variables from a `.env` file added to its environment. Passwords with `#`, `$` or
spaces arrive broken, and one file managed to run a program of its own while it was loaded. Fix it.

- A line is `NAME=VALUE`, optionally with `export ` in front. Empty lines and lines whose first non-space character is `#` are skipped. Spaces around
  the name and around the value are dropped. Lines may end with `\r\n`, and the last one may have no line end.
- `NAME` is letters, digits and `_`, not starting with a digit. Any other line is an error: say which line number on standard error, exit
  with 2, and do not run the command. The same goes for a file that cannot be read.
- A value in single quotes is taken as it is, up to the closing quote. In double quotes, `\n`, `\"`, `\\` and `\$` stand for a line break, `"`, `\` and
  `$`; any other backslash stays. A quoted value must end with its closing quote, or it is an error.
- An unquoted value is taken as it is, but a `#` with a space before it starts a comment. The value may contain `=`.
- Nothing is ever expanded or executed. A later line wins over an earlier one, and the file wins over the variables that were set before.
- The command gets its arguments unchanged, and its exit code is ours.
