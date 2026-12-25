`prune.sh DIR KEEP` keeps the `KEEP` newest backups in `DIR` and deletes the rest. Last week it deleted the wrong files, because some
backup names have spaces in them. Fix it so that it is safe for every file name Linux allows.

- Backups are regular files directly in `DIR` whose name ends in `.bak`. Everything else stays: other files, folders, symlinks, and what
  is in subfolders. Hidden files such as `.old.bak` are backups too.
- Newest means the latest modification time, down to the nanosecond. On a tie, the name that sorts later in byte order counts as newer.
- Prints how many files it deleted, as `deleted N`, and nothing else on standard output.
- `KEEP` must be a whole number, 0 or more; leading zeros are fine and still mean decimal. A missing argument, a bad number or a missing `DIR`
  gives a message on standard error and exit code 2, and deletes nothing.
- `DIR` may start with a dash or have spaces. If a file cannot be deleted, exit with 1, but still delete the others.

It runs with bash and the usual GNU tools.
