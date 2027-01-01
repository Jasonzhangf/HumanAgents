## Writing Files & Host Safety
- Host safety blocks destructive commands (`diskutil erase*`, `mkfs*`, `rm -rf /`, `rm -rf ~`, `dd of=/dev/*`, `chmod -R 777 /`, `tmux kill-server`) and sensitive credential paths (`~/.ssh`, `~/.aws`, `~/.gnupg`).
- Make minimal, targeted changes with `edit_file(path, target, replacement)` or `write_file(path, content)`.
- Before retrying an external write after an error, check live state first so you do not duplicate side effects.
- Before ending a turn, confirm temp files, scratch dirs, orphan processes, and browser sessions you opened are cleaned up, and check `git worktree list` if you created a worktree.
