| scenario | changes made | folder untouched | back one turn | back to start | fork kept apart | apply is exact | unapply is exact |
|---|---|---|---|---|---|---|---|
| edit-tool | yes | yes | yes | yes | yes | yes | yes |
| shell-sed | yes | yes | yes | yes | yes | yes | yes |
| generated-files | yes | yes | yes | yes | yes | yes | yes |
| shell-delete | yes | yes | yes | yes | yes | yes | yes |
| rename-folder | yes | yes | yes | yes | yes | yes | yes |
| chmod | yes | yes | yes | yes | yes | **no** | yes |
| ignored-output | yes | yes | yes | yes | yes | yes | yes |
| nested-folders | yes | yes | yes | yes | yes | **no** | yes |
| symlinks | yes | yes | yes | yes | yes | yes | yes |
| binary-file | yes | yes | yes | yes | yes | yes | yes |
| change-then-revert | yes | yes | yes | yes | yes | yes | yes |
| large-folder | yes | yes | yes | yes | yes | yes | yes |
| **total** | 12 of 12 | 12 of 12 | 12 of 12 | 12 of 12 | 12 of 12 | 10 of 12 | 12 of 12 |

- chmod, apply is exact: mode 755, not 700: src
- nested-folders, apply is exact: missing folder a/empty; extra folder empty
- edit-tool: apply left out 1 path and said so, under: dist
- edit-tool: unapply gave 3 files a new modification time
- shell-sed: apply left out 1 path and said so, under: dist
- shell-sed: unapply gave 2 files a new modification time
- generated-files: apply left out 1 path and said so, under: dist
- generated-files: unapply gave 2 files a new modification time
- shell-delete: apply left out 2 paths and said so, under: dist
- shell-delete: unapply gave 3 files a new modification time
- rename-folder: apply left out 1 path and said so, under: dist
- rename-folder: unapply gave 3 files a new modification time
- chmod: apply left out 1 path and said so, under: dist
- chmod: unapply gave 3 files a new modification time
- ignored-output: apply left out 4 paths and said so, under: debug.log, dist
- ignored-output: unapply gave 2 files a new modification time
- nested-folders: apply left out 1 path and said so, under: dist
- nested-folders: unapply gave 2 files a new modification time
- symlinks: apply left out 2 paths and said so, under: dangling, dist
- symlinks: unapply gave 2 files a new modification time
- binary-file: apply left out 1 path and said so, under: dist
- binary-file: unapply gave 4 files a new modification time
- change-then-revert: apply left out 1 path and said so, under: dist
- change-then-revert: unapply gave 2 files a new modification time
- large-folder: apply left out 1 path and said so, under: dist
- large-folder: unapply gave 2002 files a new modification time
